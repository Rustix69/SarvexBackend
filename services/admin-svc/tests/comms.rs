//! Announcements, requests, votes and the listing hook, against a real Postgres (migration 000037 applied).
//! Set ADMIN_TEST_DATABASE_URL to run.

use admin_svc::{auth, comms, config::Config, router, AppState};
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, Row};
use std::net::SocketAddr;
use tower::ServiceExt;

const PASSWORD: &str = "Correct-Horse-Battery-9";
/// Both tests reset admin.operators; they take turns.
static DB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn call(app: &axum::Router, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    let mut req = builder.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:4000".parse::<SocketAddr>().unwrap()));
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn cleanup(pool: &sqlx::PgPool) {
    for q in [
        "DELETE FROM comms.polls WHERE question LIKE 'ZCTEST%' OR request_id IN (SELECT request_id FROM refdata.market_requests WHERE user_id LIKE 'zc-%')",
        "DELETE FROM refdata.market_requests WHERE user_id LIKE 'zc-%'",
        "DELETE FROM comms.announcements WHERE title LIKE 'ZCTEST%' OR dedupe_key LIKE 'listing:XEV-ZCTEST%'",
        "DELETE FROM gateway.notifications WHERE user_id LIKE 'zc-%'",
        "DELETE FROM refdata.contract_state_history WHERE ticker LIKE '%ZCTEST%'",
        "DELETE FROM refdata.contracts WHERE ticker LIKE '%ZCTEST%'",
        "DELETE FROM refdata.events WHERE event_ticker LIKE '%ZCTEST%'",
        "DELETE FROM refdata.series WHERE series_ticker LIKE '%ZCTEST%'",
        "DELETE FROM admin.listing_runs",
    ] {
        sqlx::query(q).execute(pool).await.unwrap();
    }
}

async fn notes(pool: &sqlx::PgPool, user: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM gateway.notifications WHERE user_id = $1 ORDER BY notification_id")
        .bind(user)
        .fetch_all(pool)
        .await
        .unwrap()
}

fn listing(event: &str, code: &str, strikes: &[&str], close: &str, announce: bool) -> Value {
    let contracts: Vec<Value> = strikes
        .iter()
        .map(|k| {
            json!({
                "ticker": format!("SX-ZCTEST-{code}-T{k}"), "event_ticker": event, "series_ticker": "SX-ZCTEST",
                "kind": "BINARY", "question": format!("Will the rate be above {k} on {code}?"),
                "tick_size": 1, "min_price_ticks": 1, "max_price_ticks": 99,
                "close_at": close, "expected_resolution_at": close,
                "settlement_source": "Central bank release",
                "payoff": {"type": "above", "strike": k},
                "meta": {"category": "Economics", "pair_id": "ZCTEST-P"}
            })
        })
        .collect();
    json!({
        "series": {"series_ticker": "SX-ZCTEST", "title": "Comms test"},
        "event": {"event_ticker": event, "series_ticker": "SX-ZCTEST", "title": "ZCTEST policy rate decision",
                  "expected_resolution_at": close, "outcome_divider": 100},
        "contracts": contracts,
        "announce": announce,
    })
}

#[tokio::test]
async fn announcements_requests_votes_and_listing_messages() {
    let _turn = DB.lock().await;
    let Ok(url) = std::env::var("ADMIN_TEST_DATABASE_URL") else {
        eprintln!("skipped: ADMIN_TEST_DATABASE_URL not set");
        return;
    };
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await.unwrap();
    cleanup(&pool).await;
    sqlx::query("DELETE FROM admin.operators").execute(&pool).await.unwrap();
    let mut cfg = Config::for_tests();
    cfg.bootstrap_username = Some("admin".into());
    cfg.bootstrap_password = Some(PASSWORD.into());
    auth::bootstrap(&pool, &cfg).await.unwrap();
    let hash = sarvex_auth::hash_password(PASSWORD).unwrap();
    for (user, role) in [("reader", "ANALYST"), ("op", "OPERATOR")] {
        sqlx::query("INSERT INTO admin.operators (username, username_normalized, display_name, role, password_hash) VALUES ($1, $1, $1, $2, $3)")
            .bind(user).bind(role).bind(&hash).execute(&pool).await.unwrap();
    }
    let app = router(AppState::new(pool.clone(), cfg).unwrap());
    let login = |user: &'static str| {
        let app = app.clone();
        async move {
            let (_, l) = call(&app, "POST", "/admin/v1/auth/login", None, Some(json!({"username": user, "password": PASSWORD}))).await;
            l["token"].as_str().unwrap().to_owned()
        }
    };
    let owner = login("admin").await;
    let operator = login("op").await;
    let reader = login("reader").await;

    // ---------------------------------------------------------------- announcements
    let item = json!({"category": "UPDATE", "severity": "IMPORTANT", "title": "ZCTEST maintenance Sunday", "body": "Order entry pauses for 30 minutes."});
    assert_eq!(call(&app, "POST", "/admin/v1/announcements", Some(&reader), Some(item.clone())).await.0, StatusCode::FORBIDDEN);
    let (st, r) = call(&app, "POST", "/admin/v1/announcements", Some(&operator), Some(item)).await;
    assert_eq!(st, StatusCode::CREATED, "OPERATOR may send Important items: {r}");
    let id = r["announcement"]["announcement_id"].as_i64().unwrap();
    assert_eq!(r["announcement"]["status"], "DRAFT");
    assert_eq!(call(&app, "POST", "/admin/v1/announcements", Some(&owner), Some(json!({"category": "UPDATE", "title": "x"}))).await.0, StatusCode::BAD_REQUEST);

    let (st, r) = call(&app, "POST", &format!("/admin/v1/announcements/{id}/publish"), Some(&operator), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["announcement"]["status"], "PUBLISHED");
    assert!(r["announcement"]["published_at"].is_string());
    assert_eq!(call(&app, "POST", &format!("/admin/v1/announcements/{id}/publish"), Some(&operator), None).await.0, StatusCode::CONFLICT);

    let (st, r) = call(&app, "PATCH", &format!("/admin/v1/announcements/{id}"), Some(&owner), Some(json!({"body": "Order entry pauses for 20 minutes."}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["changed"], true);
    assert!(r["announcement"]["edited_at"].is_string(), "editing a published item marks it edited");
    assert_eq!(r["announcement"]["severity"], "IMPORTANT", "fields not named stay");
    let (_, r) = call(&app, "PATCH", &format!("/admin/v1/announcements/{id}"), Some(&owner), Some(json!({}))).await;
    assert_eq!(r["changed"], false);

    let (st, _) = call(&app, "POST", &format!("/admin/v1/announcements/{id}/withdraw"), Some(&owner), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/announcements/{id}/withdraw"), Some(&owner), None).await.0, StatusCode::CONFLICT);
    assert_eq!(call(&app, "PATCH", &format!("/admin/v1/announcements/{id}"), Some(&owner), Some(json!({"title": "ZCTEST again"}))).await.0, StatusCode::CONFLICT);
    assert_eq!(call(&app, "POST", "/admin/v1/announcements/999999999/withdraw", Some(&owner), None).await.0, StatusCode::NOT_FOUND);

    // Scheduled for later, then published by the job once due.
    let (_, r) = call(&app, "POST", "/admin/v1/announcements", Some(&owner), Some(json!({"category": "UPDATE", "title": "ZCTEST fee change"}))).await;
    let later = r["announcement"]["announcement_id"].as_i64().unwrap();
    let when = (chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    let (_, r) = call(&app, "POST", &format!("/admin/v1/announcements/{later}/publish"), Some(&owner), Some(json!({"publish_at": when}))).await;
    assert_eq!(r["announcement"]["status"], "SCHEDULED");
    sqlx::query("UPDATE comms.announcements SET publish_at = now() - interval '1 second' WHERE announcement_id = $1").bind(later).execute(&pool).await.unwrap();
    let run = comms::run_job_once(&pool).await.unwrap();
    assert!(run.ran && run.published >= 1, "{run:?}");
    let status: String = sqlx::query_scalar("SELECT status FROM comms.announcements WHERE announcement_id = $1").bind(later).fetch_one(&pool).await.unwrap();
    assert_eq!(status, "PUBLISHED");

    let (st, r) = call(&app, "GET", "/admin/v1/announcements?status=withdrawn", Some(&reader), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["announcements"].as_array().unwrap().iter().any(|a| a["announcement_id"] == id));

    // ---------------------------------------------------------------- requests and a vote
    let request: i64 = sqlx::query_scalar(
        "INSERT INTO refdata.market_requests (user_id, question, kind, category) VALUES ('zc-req', 'ZCTEST will NIFTY 50 close above 26,000?', 'BINARY', 'Finance') RETURNING request_id",
    )
    .fetch_one(&pool).await.unwrap();
    let (st, r) = call(&app, "GET", "/admin/v1/requests?status=requested", Some(&reader), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["requests"].as_array().unwrap().iter().any(|q| q["request_id"] == request && q["same_count"] == 1));

    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{request}/review"), Some(&reader), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{request}/review"), Some(&operator), None).await.0, StatusCode::OK);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{request}/review"), Some(&operator), None).await.0, StatusCode::CONFLICT);

    let (st, r) = call(&app, "POST", "/admin/v1/polls", Some(&operator), Some(json!({"request_id": request, "details": "Weekly strikes."}))).await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    let poll = r["poll"]["poll_id"].as_i64().unwrap();
    assert_eq!(r["poll"]["question"], "ZCTEST will NIFTY 50 close above 26,000?");
    let opens = chrono::DateTime::parse_from_rfc3339(r["poll"]["opens_at"].as_str().unwrap()).unwrap();
    let closes = chrono::DateTime::parse_from_rfc3339(r["poll"]["closes_at"].as_str().unwrap()).unwrap();
    assert!(((closes - opens).num_hours() - 7 * 24).abs() <= 1, "7 days by default");
    let row = sqlx::query("SELECT status, poll_id FROM refdata.market_requests WHERE request_id = $1").bind(request).fetch_one(&pool).await.unwrap();
    assert_eq!((row.get::<String, _>("status"), row.get::<Option<i64>, _>("poll_id")), ("IN_VOTE".to_owned(), Some(poll)));
    assert_eq!(notes(&pool, "zc-req").await, ["REQUEST_UNDER_REVIEW", "REQUEST_IN_VOTE"]);
    assert_eq!(call(&app, "POST", "/admin/v1/polls", Some(&operator), Some(json!({"request_id": request}))).await.0, StatusCode::CONFLICT);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{request}/decline"), Some(&operator), Some(json!({"reason": "Not now"}))).await.0, StatusCode::CONFLICT);

    for (user, choice, size) in [("zc-a", "INTERESTED", Some("1K_10K")), ("zc-b", "NOT_INTERESTED", None), ("zc-req", "INTERESTED", None)] {
        sqlx::query("INSERT INTO comms.poll_votes (poll_id, user_id, choice, size_bucket) VALUES ($1, $2, $3, $4)")
            .bind(poll).bind(user).bind(choice).bind(size).execute(&pool).await.unwrap();
    }
    let (st, r) = call(&app, "GET", &format!("/admin/v1/polls/{poll}/results"), Some(&reader), None).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((r["poll"]["interested"].as_i64(), r["poll"]["total"].as_i64(), r["poll"]["interested_share"].as_i64()), (Some(2), Some(3), Some(67)));
    assert_eq!(r["sizes"]["1K_10K"], 1);
    assert_eq!(r["traded_last_30_days"]["voters"], 0);

    assert_eq!(
        call(&app, "POST", &format!("/admin/v1/polls/{poll}/outcome"), Some(&operator), Some(json!({"outcome": "DECLINED", "note": "Thin interest"}))).await.0,
        StatusCode::CONFLICT,
        "no outcome while the vote runs"
    );
    let (st, r) = call(&app, "POST", &format!("/admin/v1/polls/{poll}/close"), Some(&operator), None).await;
    assert_eq!(st, StatusCode::OK, "closing within the first hour works: {r}");
    assert_eq!(r["poll"]["status"], "CLOSED");
    assert_eq!(call(&app, "POST", &format!("/admin/v1/polls/{poll}/close"), Some(&operator), None).await.0, StatusCode::CONFLICT);
    assert_eq!(
        call(&app, "POST", &format!("/admin/v1/polls/{poll}/outcome"), Some(&operator), Some(json!({"outcome": "LISTED", "ticker": "SX-NOPE"}))).await.0,
        StatusCode::BAD_REQUEST
    );

    // ---------------------------------------------------------------- listing posts a New listings item
    let close = chrono::Utc::now() + chrono::Duration::days(30);
    let code = close.format("%y%b%d").to_string().to_uppercase();
    let (st, r) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(listing("XEV-ZCTEST-1", &code, &["4.75", "4.25", "4.50"], &close.to_rfc3339(), true))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let a = sqlx::query("SELECT category, status, title, body, link_kind, link_ref, meta, source FROM comms.announcements WHERE dedupe_key = 'listing:XEV-ZCTEST-1'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(
        (a.get::<String, _>("category"), a.get::<String, _>("status"), a.get::<String, _>("source")),
        ("LISTING".to_owned(), "PUBLISHED".to_owned(), "AUTO_LISTING".to_owned())
    );
    assert_eq!(a.get::<String, _>("title"), "ZCTEST policy rate decision");
    assert!(a.get::<String, _>("body").starts_with("3 strikes from 4.25 to 4.75."), "{}", a.get::<String, _>("body"));
    assert_eq!((a.get::<Option<String>, _>("link_kind"), a.get::<Option<String>, _>("link_ref")), (Some("EVENT".into()), Some("XEV-ZCTEST-1".into())));
    assert_eq!(a.get::<Value, _>("meta")["strikes"], 3);

    // Adding a strike to the same event later does not announce it again.
    let (st, _) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some({
        let mut more = listing("XEV-ZCTEST-1", &code, &["5.00"], &close.to_rfc3339(), true);
        more.as_object_mut().unwrap().remove("series");
        more.as_object_mut().unwrap().remove("event");
        more
    })).await;
    assert_eq!(st, StatusCode::OK);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM comms.announcements WHERE link_ref = 'XEV-ZCTEST-1'").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 1);

    // The box unticked: nothing posted.
    let (st, _) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some({
        let mut quiet = listing("XEV-ZCTEST-2", &code, &["6.00"], &close.to_rfc3339(), false);
        quiet.as_object_mut().unwrap().remove("series");
        quiet
    })).await;
    assert_eq!(st, StatusCode::OK);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM comms.announcements WHERE link_ref = 'XEV-ZCTEST-2'").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);

    // ---------------------------------------------------------------- outcome: listed
    let ticker = format!("SX-ZCTEST-{code}-T4.25");
    let (st, r) = call(&app, "POST", &format!("/admin/v1/polls/{poll}/outcome"), Some(&operator), Some(json!({"outcome": "LISTED", "ticker": ticker}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["notified"], 2, "the requester once, plus the other Interested voter");
    assert_eq!(notes(&pool, "zc-req").await, ["REQUEST_UNDER_REVIEW", "REQUEST_IN_VOTE", "REQUEST_LISTED"]);
    assert_eq!(notes(&pool, "zc-a").await, ["POLL_LISTED"]);
    assert!(notes(&pool, "zc-b").await.is_empty(), "Not for me voters are not messaged");
    let row = sqlx::query("SELECT status, listed_ticker FROM refdata.market_requests WHERE request_id = $1").bind(request).fetch_one(&pool).await.unwrap();
    assert_eq!((row.get::<String, _>("status"), row.get::<Option<String>, _>("listed_ticker")), ("LISTED".to_owned(), Some(ticker.clone())));
    let body: String = sqlx::query_scalar("SELECT body FROM comms.announcements WHERE dedupe_key = 'listing:XEV-ZCTEST-1'").fetch_one(&pool).await.unwrap();
    assert!(body.ends_with("Listed after 2 traders voted for it."), "{body}");
    assert_eq!(
        call(&app, "POST", &format!("/admin/v1/polls/{poll}/outcome"), Some(&operator), Some(json!({"outcome": "DECLINED", "note": "Changed our mind"}))).await.0,
        StatusCode::CONFLICT
    );

    // ---------------------------------------------------------------- decline and the job closing votes
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO refdata.market_requests (user_id, question, kind, category) VALUES ('zc-req2', 'ZCTEST will it rain in Dubai on 1 Jan?', 'BINARY', 'Climate') RETURNING request_id",
    )
    .fetch_one(&pool).await.unwrap();
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{other}/decline"), Some(&operator), Some(json!({"reason": ""}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{other}/decline"), Some(&operator), Some(json!({"reason": "No official source to settle it"}))).await.0, StatusCode::OK);
    assert_eq!(notes(&pool, "zc-req2").await, ["REQUEST_DECLINED"]);
    let msg: String = sqlx::query_scalar("SELECT message FROM gateway.notifications WHERE user_id = 'zc-req2'").fetch_one(&pool).await.unwrap();
    assert!(msg.contains("No official source"), "{msg}");

    let (st, r) = call(&app, "POST", "/admin/v1/polls", Some(&owner), Some(json!({"question": "ZCTEST Brent monthly average (futures)", "kind": "FUTURE", "category": "Commodities"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    let lone = r["poll"]["poll_id"].as_i64().unwrap();
    assert_eq!(call(&app, "POST", "/admin/v1/polls", Some(&owner), Some(json!({"question": "ZCTEST too long a vote", "kind": "BINARY", "category": "Finance", "closes_at": (chrono::Utc::now() + chrono::Duration::days(20)).to_rfc3339()}))).await.0, StatusCode::BAD_REQUEST);
    sqlx::query("UPDATE comms.polls SET opens_at = now() - interval '2 days', closes_at = now() - interval '1 minute' WHERE poll_id = $1").bind(lone).execute(&pool).await.unwrap();
    let run = comms::run_job_once(&pool).await.unwrap();
    assert!(run.closed >= 1, "{run:?}");
    let status: String = sqlx::query_scalar("SELECT status FROM comms.polls WHERE poll_id = $1").bind(lone).fetch_one(&pool).await.unwrap();
    assert_eq!(status, "CLOSED");
    let (st, r) = call(&app, "POST", &format!("/admin/v1/polls/{lone}/outcome"), Some(&owner), Some(json!({"outcome": "DECLINED", "note": "Too few votes"}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["notified"], 0, "no request behind it, no Interested voters told");

    // Two copies of the job: the second waits its turn instead of doing the work twice.
    let mut holder = pool.begin().await.unwrap();
    let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)").bind(comms::JOB_LOCK_KEY).fetch_one(&mut *holder).await.unwrap();
    assert!(got);
    assert_eq!(comms::run_job_once(&pool).await.unwrap(), comms::JobRun::default());
    holder.rollback().await.unwrap();

    // Everything written is in the audit log.
    let actions: Vec<String> = sqlx::query_scalar("SELECT DISTINCT action FROM admin.audit_log WHERE action LIKE 'announcement.%' OR action LIKE 'poll.%' OR action LIKE 'request.%'")
        .fetch_all(&pool).await.unwrap();
    for a in ["announcement.create", "announcement.update", "announcement.publish", "announcement.withdraw", "request.review", "request.decline", "poll.create", "poll.close", "poll.outcome"] {
        assert!(actions.iter().any(|x| x == a), "missing {a} in {actions:?}");
    }

    cleanup(&pool).await;
}

/// The next chunk of a streaming body, or None after 5 s of silence.
async fn next_chunk(body: &mut Body) -> Option<axum::body::Bytes> {
    tokio::time::timeout(std::time::Duration::from_secs(5), body.frame()).await.ok().flatten().and_then(|f| f.ok()).and_then(|f| f.into_data().ok())
}

/// A vote written to the database reaches an open admin live feed within moments.
#[tokio::test]
async fn admins_see_votes_live() {
    let _turn = DB.lock().await;
    let Ok(url) = std::env::var("ADMIN_TEST_DATABASE_URL") else {
        eprintln!("skipped: ADMIN_TEST_DATABASE_URL not set");
        return;
    };
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await.unwrap();
    sqlx::query("DELETE FROM comms.polls WHERE question LIKE 'ZCLIVE%'").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM admin.operators WHERE username = 'livewatch'").execute(&pool).await.unwrap();
    let hash = sarvex_auth::hash_password(PASSWORD).unwrap();
    sqlx::query("INSERT INTO admin.operators (username, username_normalized, display_name, role, password_hash) VALUES ('livewatch', 'livewatch', 'livewatch', 'ANALYST', $1)")
        .bind(&hash).execute(&pool).await.unwrap();
    let state = AppState::new(pool.clone(), Config::for_tests()).unwrap();
    comms::spawn_listener(pool.clone(), state.comms_live.clone());
    let app = router(state);
    let (_, l) = call(&app, "POST", "/admin/v1/auth/login", None, Some(json!({"username": "livewatch", "password": PASSWORD}))).await;
    let token = l["token"].as_str().unwrap().to_owned();

    // Signed out: refused.
    assert_eq!(call(&app, "GET", "/admin/v1/comms/live", None, None).await.0, StatusCode::UNAUTHORIZED);

    let mut req = Request::builder().method("GET").uri("/admin/v1/comms/live").header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:4000".parse::<SocketAddr>().unwrap()));
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let mut body = res.into_body();
    let mut seen = String::new();
    let first = next_chunk(&mut body).await.expect("hello event");
    assert!(String::from_utf8_lossy(&first).contains("\"hello\""));

    // Give the listener a moment to LISTEN, then open a vote and cast one.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let poll: i64 = sqlx::query_scalar("INSERT INTO comms.polls (question, kind, category, closes_at) VALUES ('ZCLIVE will this stream?', 'BINARY', 'Finance', now() + interval '7 days') RETURNING poll_id")
        .fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO comms.poll_votes (poll_id, user_id, choice) VALUES ($1, 'zc-live', 'INTERESTED')").bind(poll).execute(&pool).await.unwrap();
    for _ in 0..10 {
        let Some(chunk) = next_chunk(&mut body).await else { break };
        seen.push_str(&String::from_utf8_lossy(&chunk));
        if seen.contains("poll_counts") {
            break;
        }
    }
    assert!(seen.contains("\"poll_opened\"") && seen.contains(&format!("\"poll_id\":{poll}")), "{seen}");
    assert!(seen.contains("\"poll_counts\"") && seen.contains("\"interested\":1") && seen.contains("\"total\":1"), "{seen}");

    sqlx::query("DELETE FROM comms.polls WHERE poll_id = $1").bind(poll).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM admin.operators WHERE username = 'livewatch'").execute(&pool).await.unwrap();
}

/// Merging requests, ai_run_id on actions, warning signals, the settings endpoint and the task runner.
#[tokio::test]
async fn merges_ai_runs_signals_settings_and_tasks() {
    let _turn = DB.lock().await;
    let Ok(url) = std::env::var("ADMIN_TEST_DATABASE_URL") else {
        eprintln!("skipped: ADMIN_TEST_DATABASE_URL not set");
        return;
    };
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await.unwrap();
    cleanup(&pool).await;
    sqlx::query("DELETE FROM auth.users WHERE user_id LIKE 'zc-%'").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM admin.operators").execute(&pool).await.unwrap();
    let mut cfg = Config::for_tests();
    cfg.bootstrap_username = Some("admin".into());
    cfg.bootstrap_password = Some(PASSWORD.into());
    auth::bootstrap(&pool, &cfg).await.unwrap();
    let hash = sarvex_auth::hash_password(PASSWORD).unwrap();
    sqlx::query("INSERT INTO admin.operators (username, username_normalized, display_name, role, password_hash) VALUES ('reader', 'reader', 'reader', 'ANALYST', $1)")
        .bind(&hash).execute(&pool).await.unwrap();
    let app = router(AppState::new(pool.clone(), cfg).unwrap());
    let login = |user: &'static str| {
        let app = app.clone();
        async move {
            let (_, l) = call(&app, "POST", "/admin/v1/auth/login", None, Some(json!({"username": user, "password": PASSWORD}))).await;
            l["token"].as_str().unwrap().to_owned()
        }
    };
    let owner = login("admin").await;
    let reader = login("reader").await;

    // Settings: AI off unless switched on; anyone signed in may read them.
    let (st, c) = call(&app, "GET", "/admin/v1/config", Some(&reader), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((c["ai_enabled"].as_bool(), c["can_write"].as_bool(), c["languages"][0].as_str()), (Some(false), Some(false), Some("en")));

    // Three traders ask for the same thing in different words.
    let mut ids = Vec::new();
    for (user, q) in [("zc-main", "ZCTEST NIFTY above 26,000 on 31 March?"), ("zc-two", "ZCTEST will nifty close over 26k end of March"), ("zc-three", "ZCTEST NIFTY 26000 March close")] {
        let id: i64 = sqlx::query_scalar("INSERT INTO refdata.market_requests (user_id, question, kind, category) VALUES ($1, $2, 'BINARY', 'Finance') RETURNING request_id")
            .bind(user).bind(q).fetch_one(&pool).await.unwrap();
        ids.push(id);
    }
    let (main, two, three) = (ids[0], ids[1], ids[2]);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{two}/merge"), Some(&reader), Some(json!({"into": main}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{two}/merge"), Some(&owner), Some(json!({"into": two}))).await.0, StatusCode::BAD_REQUEST);
    let (st, r) = call(&app, "POST", &format!("/admin/v1/requests/{three}/merge"), Some(&owner), Some(json!({"into": two, "ai_run_id": 41}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    // Merging #two (which now carries #three) into main moves both.
    let (st, r) = call(&app, "POST", &format!("/admin/v1/requests/{two}/merge"), Some(&owner), Some(json!({"into": main}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["moved"].as_array().unwrap().len(), 2);
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{main}/merge"), Some(&owner), Some(json!({"into": two}))).await.0, StatusCode::CONFLICT, "not into a merged request");
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{two}/review"), Some(&owner), None).await.0, StatusCode::CONFLICT, "merged requests follow their main one");
    assert_eq!(notes(&pool, "zc-two").await, ["REQUEST_MERGED"]);
    let (_, list) = call(&app, "GET", "/admin/v1/requests?limit=50", Some(&reader), None).await;
    let row = |id: i64| list["requests"].as_array().unwrap().iter().find(|q| q["request_id"] == id).unwrap().clone();
    assert_eq!((row(main)["asked_by"].as_i64(), row(main)["merged_count"].as_i64()), (Some(3), Some(2)));
    assert_eq!(row(three)["merged_into"], main);

    // The vote opens on the main request: every merged trader is told, once.
    let (st, r) = call(&app, "POST", "/admin/v1/polls", Some(&owner),
        Some(json!({"request_id": main, "question": "ZCTEST Will NIFTY 50 close above 26,000 on 31 Mar?", "ai_run_id": 42}))).await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    let poll = r["poll"]["poll_id"].as_i64().unwrap();
    assert_eq!(r["poll"]["ai_run_id"], 42);
    assert_eq!(call(&app, "POST", "/admin/v1/polls", Some(&owner), Some(json!({"request_id": two}))).await.0, StatusCode::CONFLICT);
    for user in ["zc-main", "zc-two", "zc-three"] {
        assert_eq!(notes(&pool, user).await.iter().filter(|k| *k == "REQUEST_IN_VOTE").count(), 1, "{user}");
    }
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM refdata.market_requests WHERE request_id = ANY($1) ORDER BY request_id").bind(&ids).fetch_all(&pool).await.unwrap();
    assert!(statuses.iter().all(|s| s == "IN_VOTE"), "{statuses:?}");

    // A late duplicate merged into a request already in a vote hears that at once.
    let late: i64 = sqlx::query_scalar("INSERT INTO refdata.market_requests (user_id, question, kind, category) VALUES ('zc-late', 'ZCTEST nifty 26k march', 'BINARY', 'Finance') RETURNING request_id")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(call(&app, "POST", &format!("/admin/v1/requests/{late}/merge"), Some(&owner), Some(json!({"into": main}))).await.0, StatusCode::OK);
    assert_eq!(notes(&pool, "zc-late").await, ["REQUEST_IN_VOTE"]);

    // Warning signals: 12 voters, 6 with week-old accounts, all within 10 minutes.
    for n in 0..12 {
        let user = format!("zc-voter{n}");
        sqlx::query("INSERT INTO auth.users (user_id, email, email_normalized, created_at) VALUES ($1, $2, $2, now() - make_interval(days => $3))")
            .bind(&user).bind(format!("{user}@example.test")).bind(if n % 2 == 0 { 1 } else { 90 })
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO comms.poll_votes (poll_id, user_id, choice) VALUES ($1, $2, $3)")
            .bind(poll).bind(&user).bind(if n == 0 { "NOT_INTERESTED" } else { "INTERESTED" }).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO comms.poll_votes (poll_id, user_id, choice) VALUES ($1, 'zc-two', 'INTERESTED')").bind(poll).execute(&pool).await.unwrap();
    let (_, res) = call(&app, "GET", &format!("/admin/v1/polls/{poll}/results"), Some(&reader), None).await;
    assert_eq!((res["signals"]["voters"].as_i64(), res["signals"]["new_accounts"].as_i64()), (Some(13), Some(6)));
    assert_eq!(res["signals"]["flags"], json!(["MANY_NEW_ACCOUNTS", "VOTE_BURST"]));

    // Outcome: listed. Requesters (merged ones too) hear REQUEST_LISTED once; other Interested voters POLL_LISTED.
    sqlx::query("UPDATE comms.polls SET opens_at = now() - interval '8 days', closes_at = now() - interval '1 minute' WHERE poll_id = $1").bind(poll).execute(&pool).await.unwrap();
    let ticker = "SX-ZCTEST-OUTCOME-T1";
    sqlx::query("INSERT INTO refdata.series (series_ticker, title) VALUES ('SX-ZCTEST', 'Comms test') ON CONFLICT DO NOTHING").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO refdata.events (event_ticker, series_ticker, title, expected_resolution_at) VALUES ('XEV-ZCTEST-OUT', 'SX-ZCTEST', 'ZCTEST outcome', now() + interval '30 days') ON CONFLICT DO NOTHING").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO refdata.contracts (ticker, event_ticker, series_ticker, kind, state, question, tick_size, min_price_ticks, max_price_ticks, max_order_size, position_limit_per_user, close_at, expected_resolution_at, settlement_source) \
                 VALUES ($1, 'XEV-ZCTEST-OUT', 'SX-ZCTEST', 'BINARY', 'OPEN', 'ZCTEST?', 1, 1, 99, 1000, 1000, now() + interval '30 days', now() + interval '30 days', 'test')")
        .bind(ticker).execute(&pool).await.unwrap();
    let (st, r) = call(&app, "POST", &format!("/admin/v1/polls/{poll}/outcome"), Some(&owner), Some(json!({"outcome": "LISTED", "ticker": ticker, "ai_run_id": 43}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    for user in ["zc-main", "zc-two", "zc-three", "zc-late"] {
        let kinds = notes(&pool, user).await;
        assert_eq!(kinds.iter().filter(|k| *k == "REQUEST_LISTED").count(), 1, "{user}: {kinds:?}");
        assert!(!kinds.iter().any(|k| k == "POLL_LISTED"), "{user} voted but already heard as a requester");
    }
    assert_eq!(notes(&pool, "zc-voter1").await, ["POLL_LISTED"]);
    assert!(notes(&pool, "zc-voter0").await.is_empty(), "Not for me voters are not told");
    let listed: Vec<String> = sqlx::query_scalar("SELECT status FROM refdata.market_requests WHERE request_id = ANY($1)").bind(&ids).fetch_all(&pool).await.unwrap();
    assert!(listed.iter().all(|s| s == "LISTED"));

    // ai_run_id on announcements, and in the audit log of every action that carried one.
    let (st, r) = call(&app, "POST", "/admin/v1/announcements", Some(&owner), Some(json!({"category": "UPDATE", "title": "ZCTEST drafted by AI", "ai_run_id": 44}))).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(r["announcement"]["ai_run_id"], 44);
    assert_eq!(call(&app, "POST", "/admin/v1/announcements", Some(&owner), Some(json!({"category": "UPDATE", "title": "ZCTEST bad id", "ai_run_id": -1}))).await.0, StatusCode::BAD_REQUEST);
    let runs: Vec<i64> = sqlx::query_scalar("SELECT (detail->>'ai_run_id')::bigint FROM admin.audit_log WHERE detail ? 'ai_run_id' AND detail->>'ai_run_id' IS NOT NULL ORDER BY audit_id")
        .fetch_all(&pool).await.unwrap();
    for id in [41, 42, 43, 44] {
        assert!(runs.contains(&id), "ai_run_id {id} missing from the audit log: {runs:?}");
    }

    // The task runner: one copy at a time per task.
    sqlx::query("UPDATE comms.announcements SET status = 'SCHEDULED', publish_at = now() - interval '1 second' WHERE title = 'ZCTEST drafted by AI'").execute(&pool).await.unwrap();
    let tasks = comms::comms_tasks();
    let mut holder = pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)").bind(comms::task_lock_key(tasks[0].name)).execute(&mut *holder).await.unwrap();
    assert_eq!(comms::run_task_once(&pool, &tasks[0]).await.unwrap(), None, "held by another copy");
    sqlx::query("SELECT pg_advisory_unlock($1)").bind(comms::task_lock_key(tasks[0].name)).execute(&mut *holder).await.unwrap();
    assert!(comms::run_task_once(&pool, &tasks[0]).await.unwrap().unwrap() >= 1, "published once free");

    sqlx::query("DELETE FROM comms.poll_votes WHERE poll_id = $1").bind(poll).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM refdata.contracts WHERE ticker = $1").bind(ticker).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM auth.users WHERE user_id LIKE 'zc-%'").execute(&pool).await.unwrap();
    cleanup(&pool).await;
}
