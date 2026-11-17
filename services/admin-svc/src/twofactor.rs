//! Two-factor sign-in: finishing a login with a code, and turning the factor on and off.

use crate::{
    audit,
    auth::{self, Operator, MFA_AUDIENCE},
    error::ApiError,
    totp, AppState,
};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::Response,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::net::SocketAddr;
use uuid::Uuid;

fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "NOT_CONFIGURED",
        "two-factor sign-in is not set up on the server (ADMIN_TOTP_KEY is missing)",
    )
}

/// Keeps the admin API closed to addresses outside `ADMIN_IP_ALLOWLIST` (when one is set).
pub async fn ip_guard(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !state.cfg.ip_allowlist.is_empty() {
        let ip = auth::client_ip(request.headers(), peer);
        if !totp::ip_allowed(&state.cfg.ip_allowlist, &ip) {
            tracing::warn!(%ip, "admin request from an address outside the allow-list");
            return Err(ApiError::forbidden(
                "this address is not allowed to use the admin panel",
            ));
        }
    }
    Ok(next.run(request).await)
}

async fn load_secret(state: &AppState, id: Uuid) -> Result<Option<(Vec<u8>, i64)>, ApiError> {
    let key = state.cfg.totp_key.ok_or_else(not_configured)?;
    let row = sqlx::query(
        "SELECT totp_secret_encrypted, totp_last_step FROM admin.operators WHERE operator_id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    let stored: Option<Vec<u8>> = row.get("totp_secret_encrypted");
    let step: i64 = row.get("totp_last_step");
    Ok(match stored {
        Some(bytes) => Some((
            totp::decrypt(&key, &bytes).ok_or_else(|| {
                ApiError::internal(
                    "stored two-factor secret cannot be decrypted (wrong ADMIN_TOTP_KEY?)",
                )
            })?,
            step,
        )),
        None => None,
    })
}

/// Checks a six-digit code against the operator's secret and, if it matches, burns that step so the
/// same code cannot be used again (the UPDATE is conditional, so two parallel uses cannot both win).
async fn check_totp(state: &AppState, id: Uuid, code: &str) -> Result<bool, ApiError> {
    let Some((secret, last_step)) = load_secret(state, id).await? else {
        return Ok(false);
    };
    let Some(step) = totp::verify_code(&secret, code, Utc::now().timestamp(), last_step) else {
        return Ok(false);
    };
    let burned = sqlx::query("UPDATE admin.operators SET totp_last_step = $2, updated_at = now() WHERE operator_id = $1 AND totp_last_step < $2")
        .bind(id)
        .bind(step)
        .execute(&state.pool)
        .await?;
    Ok(burned.rows_affected() == 1)
}

/// Uses up one recovery code. Returns how many are left when it was valid.
async fn check_recovery(state: &AppState, id: Uuid, code: &str) -> Result<Option<i32>, ApiError> {
    let hash = totp::hash_recovery_code(code);
    let row = sqlx::query(
        "UPDATE admin.operators SET recovery_codes_hash = array_remove(recovery_codes_hash, $2), updated_at = now() \
         WHERE operator_id = $1 AND $2 = ANY(recovery_codes_hash) RETURNING cardinality(recovery_codes_hash) AS left_over",
    )
    .bind(id)
    .bind(hash)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row.map(|r| r.get::<i32, _>("left_over")))
}

/// A six-digit code is a TOTP; anything else is tried as a recovery code.
fn looks_like_totp(code: &str) -> bool {
    let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    digits.len() == totp::DIGITS as usize && digits.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug, Deserialize)]
pub struct MfaInput {
    mfa_token: String,
    code: String,
}

pub async fn login_mfa(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<MfaInput>,
) -> Result<Json<Value>, ApiError> {
    let ip = auth::client_ip(&headers, peer);
    let now = Utc::now();
    state
        .login_limiter
        .check(&ip, now.timestamp().max(0) as u64)
        .map_err(|retry| {
            ApiError::too_many(
                "too many sign-in attempts from this address; wait a moment and try again",
                retry,
            )
        })?;
    if input.code.trim().is_empty() || input.code.len() > 64 {
        return Err(ApiError::invalid(
            "enter the code from your authenticator app, or a recovery code",
        ));
    }
    let expired = || ApiError::unauthenticated("the sign-in expired; enter your password again");
    let claims = auth::verify_token_for(&state.cfg.jwt_secret, &input.mfa_token, MFA_AUDIENCE)
        .map_err(|_| expired())?;
    let id = Uuid::parse_str(&claims.sub).map_err(|_| expired())?;
    let operator = sqlx::query(&format!(
        "SELECT {} FROM admin.operators WHERE operator_id = $1",
        auth::OPERATOR_COLUMNS
    ))
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .map(|row| auth::OperatorRow::from_row(&row))
    .ok_or_else(expired)?;
    if operator.status != "ACTIVE" || !operator.totp_enabled {
        return Err(expired());
    }
    if let Some(until) = operator.locked_until {
        if until > now {
            return Err(ApiError::too_many(
                "this account is locked after repeated wrong attempts; try again later",
                (until - now).num_seconds().max(1) as u64,
            ));
        }
    }
    let who = (&operator.operator_id, operator.username.as_str());
    let method = if looks_like_totp(&input.code) {
        check_totp(&state, id, &input.code).await?.then_some("totp")
    } else {
        match check_recovery(&state, id, &input.code).await? {
            Some(left) => {
                let _ = audit::record(
                    &state.pool,
                    Some(who),
                    "operator.recovery_code_used",
                    "operator",
                    &operator.username,
                    json!({"ip": ip, "codes_left": left}),
                )
                .await;
                Some("recovery_code")
            }
            None => None,
        }
    };
    match method {
        Some(method) => auth::complete_login(&state, &operator, &ip, now, method).await,
        None => Err(auth::register_failure(&state, &operator, &ip, "wrong_code").await?),
    }
}

#[derive(Debug, Deserialize)]
pub struct SetupInput {
    password: String,
}

/// Step 1 of turning two-factor on: makes a secret (not active yet) and returns it for the app.
pub async fn setup(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<SetupInput>,
) -> Result<Json<Value>, ApiError> {
    let key = state.cfg.totp_key.ok_or_else(not_configured)?;
    if sarvex_auth::verify_password(&input.password, &operator.password_hash).is_err() {
        return Err(ApiError::forbidden("the password is not right"));
    }
    if operator.totp_enabled {
        return Err(ApiError::invalid(
            "two-factor sign-in is already on; turn it off first to set it up again",
        ));
    }
    let secret = totp::new_secret();
    sqlx::query("UPDATE admin.operators SET totp_secret_encrypted = $2, totp_last_step = 0, updated_at = now() WHERE operator_id = $1")
        .bind(operator.operator_id)
        .bind(totp::encrypt(&key, &secret))
        .execute(&state.pool)
        .await?;
    Ok(Json(
        json!({"secret": totp::base32(&secret), "otpauth_uri": totp::otpauth_uri(&operator.username, &secret)}),
    ))
}

#[derive(Debug, Deserialize)]
pub struct EnableInput {
    code: String,
}

/// Step 2: the first valid code turns it on and returns the recovery codes, once.
pub async fn enable(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<EnableInput>,
) -> Result<Json<Value>, ApiError> {
    if operator.totp_enabled {
        return Err(ApiError::invalid("two-factor sign-in is already on"));
    }
    if !check_totp(&state, operator.operator_id, &input.code).await? {
        return Err(ApiError::invalid("that code is not right; check the app and the clock on your phone, then try the next code"));
    }
    let codes = totp::new_recovery_codes();
    let hashes: Vec<String> = codes.iter().map(|c| totp::hash_recovery_code(c)).collect();
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE admin.operators SET totp_enabled = true, recovery_codes_hash = $2, updated_at = now() WHERE operator_id = $1 AND totp_secret_encrypted IS NOT NULL")
        .bind(operator.operator_id)
        .bind(&hashes)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Some((&operator.operator_id, operator.username.as_str())),
        "operator.totp_enabled",
        "operator",
        &operator.username,
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"enabled": true, "recovery_codes": codes})))
}

#[derive(Debug, Deserialize)]
pub struct DisableInput {
    password: String,
    code: String,
}

/// Turning it off takes the password and a current code (or a recovery code).
pub async fn disable(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<DisableInput>,
) -> Result<Json<Value>, ApiError> {
    if !operator.totp_enabled {
        return Err(ApiError::invalid("two-factor sign-in is not on"));
    }
    if sarvex_auth::verify_password(&input.password, &operator.password_hash).is_err() {
        return Err(ApiError::forbidden("the password is not right"));
    }
    let ok = if looks_like_totp(&input.code) {
        check_totp(&state, operator.operator_id, &input.code).await?
    } else {
        check_recovery(&state, operator.operator_id, &input.code)
            .await?
            .is_some()
    };
    if !ok {
        return Err(ApiError::forbidden("that code is not right"));
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE admin.operators SET totp_enabled = false, totp_secret_encrypted = NULL, totp_last_step = 0, recovery_codes_hash = '{}', updated_at = now() WHERE operator_id = $1")
        .bind(operator.operator_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Some((&operator.operator_id, operator.username.as_str())),
        "operator.totp_disabled",
        "operator",
        &operator.username,
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"enabled": false})))
}
