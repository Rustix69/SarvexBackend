//! Two-factor sign-in and the IP allow-list, against a real Postgres (same setup as tests/api.rs).

use admin_svc::{auth, config::Config, router, totp, AppState};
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

async fn call_from(
    app: &axum::Router,
    ip: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("x-real-ip", ip);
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

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_from(app, "198.51.100.1", method, path, token, body).await
}

async fn password_login(app: &axum::Router) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/login",
        None,
        Some(json!({"username": "admin", "password": PASSWORD})),
    )
    .await
}

async fn setup(app: &axum::Router, t: &str, pw: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/totp/setup",
        Some(t),
        Some(json!({"password": pw})),
    )
    .await
}

async fn enable(app: &axum::Router, t: &str, code: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/totp/enable",
        Some(t),
        Some(json!({"code": code})),
    )
    .await
}

async fn disable(app: &axum::Router, t: &str, pw: &str, code: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/totp/disable",
        Some(t),
        Some(json!({"password": pw, "code": code})),
    )
    .await
}

async fn mfa(app: &axum::Router, mfa_token: &str, code: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/admin/v1/auth/login/mfa",
        None,
        Some(json!({"mfa_token": mfa_token, "code": code})),
    )
    .await
}

fn now_step() -> i64 {
    chrono::Utc::now().timestamp() / totp::STEP_SECS
}

fn decode_base32(text: &str) -> Vec<u8> {
    let (mut out, mut buffer, mut bits) = (Vec::new(), 0u32, 0u32);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => panic!("not base32"),
        } as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            out.push((buffer >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    out
}

#[tokio::test]
async fn two_factor_flow() {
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
    let app = router(AppState::new(pool.clone(), cfg.clone()).unwrap());

    // Without two-factor, the password alone signs in (and says two-factor is off).
    let (status, body) = password_login(&app).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["operator"]["totp_enabled"], false);
    let token = body["token"].as_str().unwrap().to_owned();

    // Turning it on needs the password; setup returns a secret that is not active yet.
    assert_eq!(
        setup(&app, &token, "wrong-password-12").await.0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = setup(&app, &token, PASSWORD).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let secret = decode_base32(body["secret"].as_str().unwrap());
    assert!(body["otpauth_uri"]
        .as_str()
        .unwrap()
        .starts_with("otpauth://totp/"));
    assert!(
        password_login(&app).await.1["token"].is_string(),
        "not active until confirmed"
    );
    // The secret is not stored in the clear.
    let stored: Vec<u8> = sqlx::query_scalar("SELECT totp_secret_encrypted FROM admin.operators")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!stored.windows(secret.len()).any(|w| w == secret.as_slice()));

    // A wrong code does not enable it; the right one does and returns recovery codes once.
    assert_eq!(
        enable(&app, &token, "000000").await.0,
        StatusCode::BAD_REQUEST
    );
    let code = totp::code_at_step(&secret, now_step() as u64);
    let (status, body) = enable(&app, &token, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recovery: Vec<String> = body["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(recovery.len(), totp::RECOVERY_CODE_COUNT);
    let hashes: Vec<String> =
        sqlx::query_scalar("SELECT unnest(recovery_codes_hash) FROM admin.operators")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(hashes.len(), recovery.len());
    assert!(
        recovery.iter().all(|c| !hashes.contains(c)),
        "only hashes are stored"
    );

    // Now the password gives no session, only a short-lived token that cannot open the API.
    let (status, body) = password_login(&app).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mfa_required"], true);
    assert!(body.get("token").is_none());
    let mfa_token = body["mfa_token"].as_str().unwrap().to_owned();
    assert_eq!(
        call(&app, "GET", "/admin/v1/overview", Some(&mfa_token), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "the code-step token is not a session"
    );

    // The step used to enable it is burned, so its code is refused; the next step's code works once.
    assert_eq!(
        mfa(&app, &mfa_token, &code).await.0,
        StatusCode::UNAUTHORIZED,
        "replay of the enabling code"
    );
    let next = totp::code_at_step(&secret, (now_step() + 1) as u64);
    let (status, body) = mfa(&app, &mfa_token, &next).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session = body["token"].as_str().unwrap().to_owned();
    assert_eq!(
        call(&app, "GET", "/admin/v1/overview", Some(&session), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        mfa(&app, &mfa_token, &next).await.0,
        StatusCode::UNAUTHORIZED,
        "the same code twice"
    );

    // A session token is not accepted in place of the code-step token, and junk is refused.
    assert_eq!(
        mfa(&app, &session, "123456").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        mfa(&app, "junk", "123456").await.0,
        StatusCode::UNAUTHORIZED
    );

    // A recovery code works once.
    let (_, body) = password_login(&app).await;
    let mfa_token = body["mfa_token"].as_str().unwrap().to_owned();
    let (status, body) = mfa(&app, &mfa_token, &recovery[0].to_uppercase()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        mfa(&app, &mfa_token, &recovery[0]).await.0,
        StatusCode::UNAUTHORIZED,
        "recovery code reused"
    );

    // Earlier replays counted as failures; start the lockout check from a clean counter.
    sqlx::query("UPDATE admin.operators SET failed_attempts = 0")
        .execute(&pool)
        .await
        .unwrap();

    // Wrong codes count toward the lockout: five in a row lock the account, even for the right code.
    let (_, body) = password_login(&app).await;
    let mfa_token = body["mfa_token"].as_str().unwrap().to_owned();
    for _ in 0..4 {
        assert_eq!(
            mfa(&app, &mfa_token, "000000").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        mfa(&app, &mfa_token, "000000").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let good = totp::code_at_step(&secret, (now_step() + 2) as u64);
    assert_eq!(
        mfa(&app, &mfa_token, &good).await.0,
        StatusCode::TOO_MANY_REQUESTS,
        "locked"
    );
    sqlx::query("UPDATE admin.operators SET locked_until = NULL")
        .execute(&pool)
        .await
        .unwrap();

    // Turning it off needs the password and a code.
    let (_, body) = password_login(&app).await;
    let mfa_token = body["mfa_token"].as_str().unwrap().to_owned();
    let (_, body) = mfa(&app, &mfa_token, &recovery[1]).await;
    let session = body["token"].as_str().unwrap().to_owned();
    assert_eq!(
        disable(&app, &session, "wrong-password-12", &recovery[2])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        disable(&app, &session, PASSWORD, "000000").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        disable(&app, &session, PASSWORD, &recovery[2]).await.0,
        StatusCode::OK
    );
    assert!(
        password_login(&app).await.1["token"].is_string(),
        "back to password only"
    );
    let off: (bool, Option<Vec<u8>>) =
        sqlx::query_as("SELECT totp_enabled, totp_secret_encrypted FROM admin.operators")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!off.0 && off.1.is_none());

    // The audit log records the enabling, the recovery-code use and the disabling.
    let actions: Vec<String> = sqlx::query_scalar("SELECT DISTINCT action FROM admin.audit_log")
        .fetch_all(&pool)
        .await
        .unwrap();
    for expected in [
        "operator.totp_enabled",
        "operator.recovery_code_used",
        "operator.totp_disabled",
        "operator.login_password_ok",
    ] {
        assert!(
            actions.iter().any(|a| a == expected),
            "audit missing {expected}: {actions:?}"
        );
    }

    // Fails closed when the server has no key: no enrolment.
    let mut keyless = cfg.clone();
    keyless.totp_key = None;
    let app2 = router(AppState::new(pool.clone(), keyless).unwrap());
    let (_, body) = password_login(&app2).await;
    let t = body["token"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &app2,
        "POST",
        "/admin/v1/auth/totp/setup",
        Some(&t),
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    // IP allow-list: outside addresses get 403 on the admin API (sign-in included), health stays open.
    let mut walled = cfg.clone();
    walled.ip_allowlist = vec![totp::Cidr::parse("203.0.113.0/24").unwrap()];
    let app3 = router(AppState::new(pool.clone(), walled).unwrap());
    let login_body = Some(json!({"username": "admin", "password": PASSWORD}));
    assert_eq!(
        call_from(
            &app3,
            "198.51.100.1",
            "POST",
            "/admin/v1/auth/login",
            None,
            login_body.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call_from(
            &app3,
            "203.0.113.9",
            "POST",
            "/admin/v1/auth/login",
            None,
            login_body
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call_from(&app3, "198.51.100.1", "GET", "/healthz", None, None)
            .await
            .0,
        StatusCode::OK
    );

    sqlx::query("DELETE FROM admin.operators")
        .execute(&pool)
        .await
        .unwrap();
}
