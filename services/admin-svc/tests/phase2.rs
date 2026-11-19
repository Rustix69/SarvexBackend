//! Users and system-health endpoints, against a real Postgres (same setup as tests/api.rs).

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

#[tokio::test]
async fn users_and_health() {
    let Ok(url) = std::env::var("ADMIN_TEST_DATABASE_URL") else {
        eprintln!("skipped: ADMIN_TEST_DATABASE_URL not set");
        return;
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query("DELETE FROM admin.operators")
        .execute(&pool)
        .await
        .unwrap();
    let mut cfg = Config::for_tests();
    cfg.bootstrap_username = Some("admin".into());
    cfg.bootstrap_password = Some(PASSWORD.into());
    auth::bootstrap(&pool, &cfg).await.unwrap();
    let app = router(AppState::new(pool.clone(), cfg).unwrap());

    // No token: refused.
    assert_eq!(
        call(&app, "GET", "/admin/v1/users", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/admin/v1/system/health", None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    let (_, login) = call(
        &app,
        "POST",
        "/admin/v1/auth/login",
        None,
        Some(json!({"username": "admin", "password": PASSWORD})),
    )
    .await;
    let token = login["token"].as_str().unwrap().to_owned();

    // A registered user and a ledger-only bot.
    sqlx::query("DELETE FROM auth.users WHERE user_id = 'u_p2_alice'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO auth.users (user_id, email, email_normalized) VALUES ('u_p2_alice', 'alice@p2.test', 'alice@p2.test')")
        .execute(&pool)
        .await
        .unwrap();

    let (status, list) = call(
        &app,
        "GET",
        "/admin/v1/users?q=p2_alice&type=registered&sort=cash&dir=asc",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["user_id"], "u_p2_alice");
    assert_eq!(list["items"][0]["status"], "ACTIVE");
    assert_eq!(list["items"][0]["cash_micro_usdc"], 0);

    // The search text is data: a quote and wildcard characters match nothing and break nothing.
    let (status, none) = call(
        &app,
        "GET",
        "/admin/v1/users?q=%27%25_%5C&type=all",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(none["total"], 0);

    for bad in [
        "/admin/v1/users?sort=password_hash",
        "/admin/v1/users?type=nope",
        "/admin/v1/users?status=x",
    ] {
        assert_eq!(
            call(&app, "GET", bad, Some(&token), None).await.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }

    let (status, profile) = call(
        &app,
        "GET",
        "/admin/v1/users/u_p2_alice",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["account"]["email"], "alice@p2.test");
    assert!(profile["positions"].as_array().unwrap().is_empty());
    assert_eq!(profile["totals"]["fills"], 0);
    // No secrets in the profile.
    assert!(!profile.to_string().contains("hash"));

    assert_eq!(
        call(
            &app,
            "GET",
            "/admin/v1/users/u_nobody_here",
            Some(&token),
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Health: every service is unreachable in a test run, and the database parts still answer.
    let (status, health) = call(&app, "GET", "/admin/v1/system/health", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{health}");
    assert_eq!(health["all_services_ok"], false);
    assert_eq!(health["services"].as_array().unwrap().len(), 12);
    let backlogs = health["backlogs"].as_array().unwrap();
    assert_eq!(backlogs.len(), 4);
    for b in backlogs {
        assert!(b.get("error").is_none(), "backlog query failed: {b}");
    }
    assert!(health["position_lag"].is_array());

    // Contract catalog: filters validate, and a seeded contract opens with all its parts.
    for bad in [
        "/admin/v1/contracts?state=NOPE",
        "/admin/v1/contracts?kind=x",
        "/admin/v1/contracts?sort=id;drop",
    ] {
        assert_eq!(
            call(&app, "GET", bad, Some(&token), None).await.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let (status, cl) = call(
        &app,
        "GET",
        "/admin/v1/contracts?limit=5&sort=volume_24h&open_past_close=true&closing_within_hours=48",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cl}");
    let (status, cl) = call(
        &app,
        "GET",
        "/admin/v1/contracts?limit=5",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cl}");
    if let Some(first) = cl["items"].get(0) {
        let t = first["ticker"].as_str().unwrap();
        let (status, d) = call(
            &app,
            "GET",
            &format!("/admin/v1/contracts/{t}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
        assert_eq!(d["contract"]["ticker"], t);
        assert!(d["trades"].is_array() && d["holders"].is_array() && d["candles"].is_array());
    }
    assert_eq!(
        call(
            &app,
            "GET",
            "/admin/v1/contracts/NO-SUCH-TICKER",
            Some(&token),
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Order, fill, settlement and ledger explorers: every list answers, bad filters are refused.
    for path in [
        "/admin/v1/orders?limit=5",
        "/admin/v1/orders?user_id=u_nobody&status=OPEN&side=1&from=2020-01-01T00:00:00Z&before_ts=2099-01-01T00:00:00Z&before_id=z",
        "/admin/v1/fills?limit=5&before_seq=999999999",
        "/admin/v1/trigger-orders",
        "/admin/v1/settlements",
        "/admin/v1/event-settlements?status=COMPLETED",
        "/admin/v1/resolutions?q=x",
        "/admin/v1/ledger/accounts?type=REVENUE",
        "/admin/v1/ledger/accounts/1/entries",
        "/admin/v1/ledger/transactions?reason_code=X",
        "/admin/v1/ledger/holds?status=ACTIVE",
    ] {
        let (status, body) = call(&app, "GET", path, Some(&token), None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    for bad in [
        "/admin/v1/orders?status=NOPE",
        "/admin/v1/settlements?status=NOPE",
        "/admin/v1/ledger/accounts?type=NOPE",
        "/admin/v1/ledger/holds?status=NOPE",
    ] {
        assert_eq!(
            call(&app, "GET", bad, Some(&token), None).await.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    for missing in [
        "/admin/v1/orders/no-such-order",
        "/admin/v1/settlements/NO-SUCH",
        "/admin/v1/event-settlements/NO-SUCH",
        "/admin/v1/ledger/transactions/999999999",
    ] {
        assert_eq!(
            call(&app, "GET", missing, Some(&token), None).await.0,
            StatusCode::NOT_FOUND,
            "{missing}"
        );
    }
    // A real transaction and order, so the detail views run against rows.
    let tx: Option<i64> =
        sqlx::query_scalar("SELECT tx_id FROM ledger.transactions ORDER BY tx_id DESC LIMIT 1")
            .fetch_optional(&pool)
            .await
            .unwrap();
    if let Some(tx) = tx {
        let (status, d) = call(
            &app,
            "GET",
            &format!("/admin/v1/ledger/transactions/{tx}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
        assert_eq!(d["balanced"], true);
    }
    let order: Option<String> = sqlx::query_scalar("SELECT order_id FROM orders.orders LIMIT 1")
        .fetch_optional(&pool)
        .await
        .unwrap();
    if let Some(o) = order {
        let (status, d) = call(
            &app,
            "GET",
            &format!("/admin/v1/orders/{o}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
    }

    // Analytics and the activity feed.
    for path in [
        "/admin/v1/activity",
        "/admin/v1/analytics/daily?days=7",
        "/admin/v1/analytics/daily?days=30&include_bots=true",
        "/admin/v1/analytics/top-markets?by=fills&days=7",
        "/admin/v1/analytics/top-users?by=fees&include_bots=true",
        "/admin/v1/analytics/breakdown?dim=category",
        "/admin/v1/analytics/breakdown?dim=series",
        "/admin/v1/analytics/heatmap",
        "/admin/v1/analytics/bot-share?days=7",
        "/admin/v1/analytics/orders",
        "/admin/v1/audit?operator=nobody&target_type=user&from=2020-01-01T00:00:00Z&to=2100-01-01T00:00:00Z",
        "/admin/v1/search?q=alice",
        "/admin/v1/search?q=%25%27%3B--",
        "/admin/v1/overview",
    ] {
        let (status, body) = call(&app, "GET", path, Some(&token), None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let (_, daily) = call(
        &app,
        "GET",
        "/admin/v1/analytics/daily?days=7",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(daily["days"].as_array().unwrap().len(), 7);
    let (_, found) = call(&app, "GET", "/admin/v1/search?q=u_p2_al", Some(&token), None).await;
    assert_eq!(found["users"][0]["user_id"], "u_p2_alice");
    for bad in ["/admin/v1/search?q=a", "/admin/v1/search", "/admin/v1/audit?from=notadate"] {
        let (st, _) = call(&app, "GET", bad, Some(&token), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = call(&app, "GET", "/admin/v1/search?q=alice", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (_, heat) = call(
        &app,
        "GET",
        "/admin/v1/analytics/heatmap",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(heat["grid"].as_array().unwrap().len(), 7);
    for bad in [
        "/admin/v1/analytics/top-markets?by=x",
        "/admin/v1/analytics/top-users?by=x",
        "/admin/v1/analytics/breakdown?dim=x",
    ] {
        assert_eq!(
            call(&app, "GET", bad, Some(&token), None).await.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }

    sqlx::query("DELETE FROM auth.users WHERE user_id = 'u_p2_alice'")
        .execute(&pool)
        .await
        .unwrap();
}
