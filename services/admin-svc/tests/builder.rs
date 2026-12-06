//! Contract builder (plan steps 22-24) against a real Postgres.

use admin_svc::{auth, config::Config, router, AppState};
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use std::net::SocketAddr;
use tower::ServiceExt;

const PASSWORD: &str = "Correct-Horse-Battery-9";

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    let mut req = builder
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:4000".parse::<SocketAddr>().unwrap()));
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}


async fn cleanup(pool: &sqlx::PgPool) {
    for q in [
        "DELETE FROM refdata.contract_state_history WHERE ticker LIKE '%ATEST%'",
        "DELETE FROM refdata.contracts WHERE ticker LIKE '%ATEST%'",
        "DELETE FROM refdata.events WHERE event_ticker LIKE '%ATEST%'",
        "DELETE FROM refdata.series WHERE series_ticker LIKE '%ATEST%'",
        "DELETE FROM admin.listing_runs",
    ] {
        sqlx::query(q).execute(pool).await.unwrap();
    }
}

fn binary(ticker: &str, code: &str, strike: &str, close: &str) -> Value {
    json!({
        "ticker": ticker, "event_ticker": "XEV-ATEST-1", "series_ticker": "SX-ATEST",
        "kind": "BINARY", "question": format!("Will the rate be above {strike} on {code}?"),
        "tick_size": 1, "min_price_ticks": 1, "max_price_ticks": 99,
        "close_at": close, "expected_resolution_at": close,
        "settlement_source": "Central bank release",
        "payoff": {"type": "above", "strike": strike},
        "meta": {"category": "Economics", "pair_id": "ATEST-P"}
    })
}

#[tokio::test]
async fn builder_lists_contracts_safely() {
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
    sqlx::query("INSERT INTO admin.operators (username, username_normalized, display_name, role, password_hash) VALUES ('reader', 'reader', 'reader', 'ANALYST', $1)")
        .bind(&hash).execute(&pool).await.unwrap();
    let app = router(AppState::new(pool.clone(), cfg).unwrap());
    let login = |user: &'static str| {
        let app = app.clone();
        async move {
            let (_, l) = call(&app, "POST", "/admin/v1/auth/login", None,
                Some(json!({"username": user, "password": PASSWORD}))).await;
            l["token"].as_str().unwrap().to_owned()
        }
    };
    let owner = login("admin").await;
    let reader = login("reader").await;

    let close = chrono::Utc::now() + chrono::Duration::days(30);
    let code = close.format("%y%b%d").to_string().to_uppercase();
    let close_s = close.to_rfc3339();
    let future = json!({
        "ticker": format!("SXF-ATEST-{code}"), "event_ticker": "XEV-ATEST-1", "series_ticker": "SX-ATEST",
        "kind": "SCALAR", "underlying": "The policy rate (%)", "tick_size": 1,
        "min_price_ticks": 1, "max_price_ticks": 1000, "divider": 100,
        "multiplier_micro_per_display_unit": 100000000,
        "close_at": close_s, "expected_resolution_at": close_s,
        "settlement_source": "Central bank release",
        "meta": {"category": "Economics", "pair_id": "ATEST-P"}
    });
    let good = json!({
        "series": {"series_ticker": "SX-ATEST", "title": "Builder test"},
        "event": {"event_ticker": "XEV-ATEST-1", "series_ticker": "SX-ATEST", "title": "Builder test event",
                  "expected_resolution_at": close_s, "outcome_divider": 100},
        "contracts": [binary(&format!("SX-ATEST-{code}-T4.25"), &code, "4.25", &close_s), future.clone()],
    });

    // Access control.
    assert_eq!(call(&app, "POST", "/admin/v1/contracts/validate", None, Some(good.clone())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "POST", "/admin/v1/contracts/validate", Some(&reader), Some(good.clone())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", "/admin/v1/contracts", Some(&reader), Some(good.clone())).await.0, StatusCode::FORBIDDEN);

    // A bad batch reports every problem and writes nothing.
    let mut bad = good.clone();
    bad["contracts"][0]["question"] = json!("Above <K>?");
    bad["contracts"][1]["multiplier_micro_per_display_unit"] = json!(150);
    let (st, r) = call(&app, "POST", "/admin/v1/contracts/validate", Some(&owner), Some(bad.clone())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let codes: Vec<&str> = r["errors"].as_array().unwrap().iter().map(|e| e["code"].as_str().unwrap()).collect();
    assert!(codes.contains(&"UNRESOLVED_TEMPLATE_TEXT") && codes.contains(&"SCALAR_SCALING_INVALID"), "{codes:?}");
    let (st, _) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(bad)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM refdata.contracts WHERE ticker LIKE '%ATEST%'").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);

    // The seed series is off limits.
    let mut reserved = good.clone();
    reserved["contracts"][0]["series_ticker"] = json!("XLSX-STANDARD");
    let (_, r) = call(&app, "POST", "/admin/v1/contracts/validate", Some(&owner), Some(reserved)).await;
    assert!(r["errors"].to_string().contains("RESERVED_SERIES"));

    // A dry run leaves nothing behind, even though it really inserts and rolls back.
    let (st, r) = call(&app, "POST", "/admin/v1/contracts/validate", Some(&owner), Some(good.clone())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["errors"].as_array().unwrap().len(), 0, "{r}");
    assert_eq!(r["warnings"], 0, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 2);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM refdata.contracts WHERE ticker LIKE '%ATEST%'").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM refdata.series WHERE series_ticker LIKE '%ATEST%'").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);

    // Commit: the pair is listed, with the stored shape the rest of the exchange expects.
    let (st, r) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(good.clone())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 2);
    let b = sqlx::query("SELECT state::text AS state, payoff_rule, tick_value_micro, divider, multiplier_micro_usdc, listed_at, settlement_rule FROM refdata.contracts WHERE ticker = $1")
        .bind(format!("SX-ATEST-{code}-T4.25")).fetch_one(&pool).await.unwrap();
    use sqlx::Row;
    assert_eq!(b.get::<String, _>("state"), "OPEN");
    assert_eq!(b.get::<Option<Value>, _>("payoff_rule").unwrap(), json!({"type":"range","lo":426,"hi":null,"outcome_divider":100}));
    assert_eq!(b.get::<i64, _>("tick_value_micro"), 0);
    assert_eq!(b.get::<i64, _>("divider"), 100);
    assert!(b.get::<Option<i64>, _>("multiplier_micro_usdc").is_none());
    assert!(b.get::<Option<chrono::DateTime<chrono::Utc>>, _>("listed_at").is_some());
    let rule = b.get::<Value, _>("settlement_rule");
    assert_eq!(rule["category"], "Economics");
    assert_eq!(rule["leg"], "Binary");
    assert_eq!(rule["listing"]["source"], "MANUAL");
    let f = sqlx::query("SELECT tick_value_micro, multiplier_micro_per_display_unit, payoff_rule FROM refdata.contracts WHERE ticker = $1")
        .bind(format!("SXF-ATEST-{code}")).fetch_one(&pool).await.unwrap();
    assert_eq!(f.get::<i64, _>("tick_value_micro"), 1_000_000);
    assert_eq!(f.get::<i64, _>("multiplier_micro_per_display_unit"), 100_000_000);
    assert!(f.get::<Option<Value>, _>("payoff_rule").is_none());
    let hist: i64 = sqlx::query_scalar("SELECT count(*) FROM refdata.contract_state_history WHERE ticker LIKE '%ATEST%' AND changed_by = 'admin:admin' AND old_state IS NULL").fetch_one(&pool).await.unwrap();
    assert_eq!(hist, 2);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM admin.listing_runs WHERE source = 'MANUAL' AND cardinality(created) = 2").fetch_one(&pool).await.unwrap();
    assert_eq!(runs, 1);
    let aud: i64 = sqlx::query_scalar("SELECT count(*) FROM admin.audit_log WHERE action = 'contract.create' AND operator_username = 'admin'").fetch_one(&pool).await.unwrap();
    assert!(aud >= 1);
    let margin: String = sqlx::query_scalar("SELECT margin_model FROM refdata.events WHERE event_ticker = 'XEV-ATEST-1'").fetch_one(&pool).await.unwrap();
    assert_eq!(margin, "ISOLATED");

    // Listing again never overwrites: both are skipped.
    let (st, r) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(good.clone())).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 0);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 2);

    // An existing event keeps its series: a contract naming another series is refused.
    sqlx::query("INSERT INTO refdata.series (series_ticker, title) VALUES ('SX-ATEST-OTHER', 'other') ON CONFLICT DO NOTHING").execute(&pool).await.unwrap();
    let mut mismatch = binary(&format!("SX-ATEST-{code}-T5"), &code, "5", &close_s);
    mismatch["series_ticker"] = json!("SX-ATEST-OTHER");
    let (_, r) = call(&app, "POST", "/admin/v1/contracts/validate", Some(&owner),
        Some(json!({"contracts": [mismatch]}))).await;
    assert!(r["errors"].to_string().contains("EVENT_SERIES_MISMATCH"), "{r}");
    // Unknown event / series are refused too.
    let mut ghost = binary(&format!("SX-ATEST-{code}-T6"), &code, "6", &close_s);
    ghost["event_ticker"] = json!("XEV-ATEST-GHOST");
    ghost["series_ticker"] = json!("SX-ATEST-GHOST");
    let (_, r) = call(&app, "POST", "/admin/v1/contracts/validate", Some(&owner), Some(json!({"contracts": [ghost]}))).await;
    let e = r["errors"].to_string();
    assert!(e.contains("EVENT_MISSING") && e.contains("SERIES_MISSING"), "{e}");

    // Warnings need an explicit go-ahead.
    let mut odd = binary(&format!("SX-ATEST-{code}-T7"), "99ZZZ99", "7", &close_s);
    odd["meta"]["category"] = json!("Sport");
    let req = json!({"contracts": [odd], "accept_warnings": false});
    let (st, _) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(req)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM refdata.contracts WHERE ticker = $1").bind(format!("SX-ATEST-{code}-T7")).fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
    let req = json!({"contracts": [binary(&format!("SX-ATEST-{code}-T7"), "99ZZZ99", "7", &close_s)], "accept_warnings": true});
    let mut req = req;
    req["contracts"][0]["meta"]["category"] = json!("Sport");
    let (st, r) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(req)).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 1);

    // A ten-strike ladder lists in one go.
    let ladder: Vec<Value> = (0..10).map(|i| {
        let s = format!("{}", 3 + i);
        binary(&format!("SX-ATEST-{code}-L{s}"), &code, &s, &close_s)
    }).collect();
    let (st, r) = call(&app, "POST", "/admin/v1/contracts", Some(&owner), Some(json!({"contracts": ladder}))).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["created"].as_array().unwrap().len(), 10);

    // The new contracts show up in the catalog and the options list.
    let (_, cat) = call(&app, "GET", "/admin/v1/contracts?q=ATEST", Some(&owner), None).await;
    assert!(cat["items"].as_array().unwrap().len() >= 12, "{cat}");
    let (st, opts) = call(&app, "GET", "/admin/v1/listing/options", Some(&owner), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(opts["events"].to_string().contains("XEV-ATEST-1"));
    // Each event now lists its contracts (so the form can show them as already listed).
    let event = opts["events"].as_array().unwrap().iter().find(|e| e["event_ticker"] == "XEV-ATEST-1").unwrap();
    assert!(event["contracts"].as_array().unwrap().len() >= 12, "{event}");
    // Copy from last event: the series' newest event, one contract per kind, strikes sorted.
    let (st, last) = call(&app, "GET", "/admin/v1/series/SX-ATEST/last-event", Some(&owner), None).await;
    assert_eq!(st, StatusCode::OK, "{last}");
    assert_eq!(last["event"]["event_ticker"], "XEV-ATEST-1");
    assert!(last["binary"]["meta"]["category"] == "Economics", "{last}");
    assert!(last["strikes"].as_array().is_some(), "{last}");
    let (st, _) = call(&app, "GET", "/admin/v1/series/SX-ATEST-GHOST-X/last-event", Some(&owner), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    cleanup(&pool).await;
}
