//! End-to-end checks against a real Postgres with every migration applied.
//! Set ADMIN_TEST_DATABASE_URL to run (otherwise the test is skipped):
//!   ADMIN_TEST_DATABASE_URL=postgres://sarvex:pw@localhost:55432/sarvex cargo test -p admin-svc --test api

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

async fn login(app: &axum::Router, user: &str, password: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/login",
        None,
        Some(json!({"username": user, "password": password})),
    )
    .await
}

#[tokio::test]
async fn operator_flow() {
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
    auth::bootstrap(&pool, &cfg).await.unwrap(); // a second start must not create another
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM admin.operators")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let app = router(AppState::new(pool.clone(), cfg.clone()).unwrap());

    // Nothing works without a session.
    for path in ["/admin/v1/auth/me", "/admin/v1/overview", "/admin/v1/audit"] {
        assert_eq!(
            call(&app, "GET", path, None, None).await.0,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    assert_eq!(
        call(&app, "GET", "/admin/v1/overview", Some("junk"), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // A wrong password and an unknown user look the same.
    let (s1, b1) = login(&app, "admin", "wrong-password-here").await;
    let (s2, b2) = login(&app, "nobody", "wrong-password-here").await;
    assert_eq!(
        (s1, s2),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED)
    );
    assert_eq!(b1, b2);

    // The right password works (username is case-insensitive), and the token opens the API.
    let (status, body) = login(&app, "ADMIN", PASSWORD).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap().to_owned();
    assert_eq!(body["operator"]["role"], "OWNER");
    assert!(body["operator"].get("password_hash").is_none());
    let (status, me) = call(&app, "GET", "/admin/v1/auth/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["operator"]["username"], "admin");

    // Dashboard numbers come back well-formed (queries run against the real schema).
    for include in ["false", "true"] {
        let (status, ov) = call(
            &app,
            "GET",
            &format!("/admin/v1/overview?include_internal={include}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{ov}");
        for key in [
            "exchange",
            "users",
            "activity_24h",
            "activity_7d",
            "open_orders",
            "contracts",
            "funds",
            "attention",
        ] {
            assert!(ov.get(key).is_some(), "overview missing {key}");
        }
    }

    // Logins are in the audit log, and the log cannot be edited.
    let (status, audit) = call(&app, "GET", "/admin/v1/audit?limit=5", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!audit["items"].as_array().unwrap().is_empty());
    assert!(sqlx::query("UPDATE admin.audit_log SET action = 'x'")
        .execute(&pool)
        .await
        .is_err());
    assert!(sqlx::query("DELETE FROM admin.audit_log")
        .execute(&pool)
        .await
        .is_err());
    assert!(sqlx::query("TRUNCATE admin.audit_log")
        .execute(&pool)
        .await
        .is_err());

    // A trader-style token (same secret, other audience) is refused.
    let forged = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &json!({"sub": uuid::Uuid::new_v4().to_string(), "exp": chrono::Utc::now().timestamp() + 600, "aud": "sarvex-client", "iss": "sarvex"}),
        &jsonwebtoken::EncodingKey::from_secret(cfg.jwt_secret.as_bytes()),
    )
    .unwrap();
    assert_eq!(
        call(&app, "GET", "/admin/v1/auth/me", Some(&forged), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // Password change: needs the current password, enforces the rules, and the new one works.
    let change = |cur: &str, new: &str| json!({"current_password": cur, "new_password": new});
    assert_eq!(
        call(
            &app,
            "POST",
            "/admin/v1/auth/password",
            Some(&token),
            Some(change("nope-nope-nope-1", "Another-Password-77"))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/admin/v1/auth/password",
            Some(&token),
            Some(change(PASSWORD, "short"))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/admin/v1/auth/password",
            Some(&token),
            Some(change(PASSWORD, "Another-Password-77"))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        login(&app, "admin", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED,
        "old password no longer works"
    );
    assert_eq!(
        login(&app, "admin", "Another-Password-77").await.0,
        StatusCode::OK
    );

    // Five wrong passwords lock the account, even against the right password.
    for _ in 0..4 {
        assert_eq!(
            login(&app, "admin", "wrong-wrong-wrong-1").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    let (status, _) = login(&app, "admin", "wrong-wrong-wrong-1").await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the fifth wrong attempt locks"
    );
    assert_eq!(
        login(&app, "admin", "Another-Password-77").await.0,
        StatusCode::TOO_MANY_REQUESTS,
        "locked even with the right password"
    );
    sqlx::query("UPDATE admin.operators SET locked_until = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        login(&app, "admin", "Another-Password-77").await.0,
        StatusCode::OK,
        "lock expires"
    );

    // Disabling an account cuts an existing session off at once.
    let (_, body) = login(&app, "admin", "Another-Password-77").await;
    let live = body["token"].as_str().unwrap().to_owned();
    assert_eq!(
        call(&app, "GET", "/admin/v1/auth/me", Some(&live), None)
            .await
            .0,
        StatusCode::OK
    );
    sqlx::query("UPDATE admin.operators SET status = 'DISABLED'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        call(&app, "GET", "/admin/v1/auth/me", Some(&live), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login(&app, "admin", "Another-Password-77").await.0,
        StatusCode::UNAUTHORIZED
    );

    sqlx::query("DELETE FROM admin.operators")
        .execute(&pool)
        .await
        .unwrap();
}
