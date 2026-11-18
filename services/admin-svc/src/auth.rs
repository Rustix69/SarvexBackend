//! Operator sign-in: password check with lockout, signed session tokens, and the extractor every
//! protected route uses. Operators are a separate population from traders (own table, own secret).

use crate::{audit, config::Config, error::ApiError, AppState};
use axum::{
    extract::{ConnectInfo, FromRequestParts, State},
    http::{header, request::Parts, HeaderMap},
    Json,
};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{postgres::PgRow, PgPool, Row};
use std::{collections::HashMap, net::SocketAddr, sync::Mutex};
use uuid::Uuid;

pub const ISSUER: &str = "sarvex-admin";
pub const AUDIENCE: &str = "sarvex-admin";
/// Audience of the short-lived token handed out between the password step and the code step. It
/// cannot open the API: the session extractor only accepts `AUDIENCE`.
pub const MFA_AUDIENCE: &str = "sarvex-admin-mfa";
pub const MFA_TTL_SECS: i64 = 300;
/// Wrong passwords in a row before the account is locked.
pub const MAX_FAILED_ATTEMPTS: i32 = 5;
pub const LOCK_MINUTES: i64 = 15;
pub const MIN_PASSWORD_LEN: usize = 12;
const MAX_PASSWORD_LEN: usize = 128;
pub const ROLE_OWNER: &str = "OWNER";

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub role: String,
    pub iss: String,
    pub aud: String,
    pub iat: i64,
    pub exp: i64,
}

/// A signed session token and the moment it stops working.
pub fn issue_token(
    secret: &str,
    operator_id: Uuid,
    role: &str,
    ttl_secs: i64,
    now: DateTime<Utc>,
) -> Result<(String, DateTime<Utc>), ApiError> {
    issue_token_for(secret, operator_id, role, ttl_secs, now, AUDIENCE)
}

pub fn issue_token_for(
    secret: &str,
    operator_id: Uuid,
    role: &str,
    ttl_secs: i64,
    now: DateTime<Utc>,
    audience: &str,
) -> Result<(String, DateTime<Utc>), ApiError> {
    let expires = now + Duration::seconds(ttl_secs);
    let claims = Claims {
        sub: operator_id.to_string(),
        role: role.to_owned(),
        iss: ISSUER.to_owned(),
        aud: audience.to_owned(),
        iat: now.timestamp(),
        exp: expires.timestamp(),
    };
    let token = encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(ApiError::internal)?;
    Ok((token, expires))
}

pub fn verify_token(secret: &str, token: &str) -> Result<Claims, ApiError> {
    verify_token_for(secret, token, AUDIENCE)
}

pub fn verify_token_for(secret: &str, token: &str, audience: &str) -> Result<Claims, ApiError> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[audience]);
    validation.leeway = 5;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map(|data| data.claims)
    .map_err(|_| ApiError::unauthenticated("your session is not valid; sign in again"))
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

// ---------------------------------------------------------------------------
// Operators
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OperatorRow {
    pub operator_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub status: String,
    pub password_hash: String,
    pub locked_until: Option<DateTime<Utc>>,
    pub last_login_at: Option<DateTime<Utc>>,
    pub password_changed_at: DateTime<Utc>,
    pub totp_enabled: bool,
}

pub(crate) const OPERATOR_COLUMNS: &str =
    "operator_id, username, display_name, role, status, password_hash, locked_until, last_login_at, password_changed_at, totp_enabled";

impl OperatorRow {
    pub(crate) fn from_row(row: &PgRow) -> Self {
        Self {
            operator_id: row.get("operator_id"),
            username: row.get("username"),
            display_name: row.get("display_name"),
            role: row.get("role"),
            status: row.get("status"),
            password_hash: row.get("password_hash"),
            locked_until: row.get("locked_until"),
            last_login_at: row.get("last_login_at"),
            password_changed_at: row.get("password_changed_at"),
            totp_enabled: row.get("totp_enabled"),
        }
    }

    /// What the browser is told about an operator. Never the password hash.
    pub fn view(&self) -> Value {
        json!({
            "operator_id": self.operator_id,
            "username": self.username,
            "display_name": self.display_name,
            "role": self.role,
            "last_login_at": self.last_login_at.map(|t| t.to_rfc3339()),
            "password_changed_at": self.password_changed_at.to_rfc3339(),
            "totp_enabled": self.totp_enabled,
        })
    }
}

impl OperatorRow {
    pub(crate) fn username_key(&self) -> String {
        normalize_username(&self.username)
    }
}

pub fn normalize_username(username: &str) -> String {
    username.trim().to_ascii_lowercase()
}

/// The signed-in operator. Every request re-reads the operator row, so disabling an account
/// takes effect on its next request rather than when its token expires.
pub struct Operator(pub OperatorRow);

impl FromRequestParts<AppState> for Operator {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token =
            bearer(&parts.headers).ok_or_else(|| ApiError::unauthenticated("sign in first"))?;
        let claims = verify_token(&state.cfg.jwt_secret, &token)?;
        let id = Uuid::parse_str(&claims.sub)
            .map_err(|_| ApiError::unauthenticated("your session is not valid; sign in again"))?;
        let row = sqlx::query(&format!(
            "SELECT {OPERATOR_COLUMNS} FROM admin.operators WHERE operator_id = $1"
        ))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .map(|row| OperatorRow::from_row(&row))
        .ok_or_else(|| ApiError::unauthenticated("your session is not valid; sign in again"))?;
        if row.status != "ACTIVE" {
            return Err(ApiError::unauthenticated("this account is disabled"));
        }
        Ok(Operator(row))
    }
}

// ---------------------------------------------------------------------------
// Passwords
// ---------------------------------------------------------------------------

/// Why a new password is not acceptable, or `None` when it is.
pub fn password_problem(password: &str, username: &str) -> Option<String> {
    let length = password.chars().count();
    if length < MIN_PASSWORD_LEN {
        return Some(format!("use at least {MIN_PASSWORD_LEN} characters"));
    }
    if length > MAX_PASSWORD_LEN {
        return Some(format!("use at most {MAX_PASSWORD_LEN} characters"));
    }
    let lower = password.to_ascii_lowercase();
    let name = normalize_username(username);
    if !name.is_empty() && lower.contains(&name) {
        return Some("the password must not contain the username".to_owned());
    }
    let mut chars = password.chars();
    if let Some(first) = chars.next() {
        if chars.all(|c| c == first) {
            return Some("the password is too repetitive".to_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Rate limit and client address
// ---------------------------------------------------------------------------

/// Fixed-window limiter for sign-in attempts per client address.
pub struct LoginLimiter {
    per_minute: u32,
    windows: Mutex<HashMap<String, (u64, u32)>>,
}

impl LoginLimiter {
    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// `Err(seconds_until_reset)` when this address has used up its attempts for the minute.
    pub fn check(&self, key: &str, now_secs: u64) -> Result<(), u64> {
        if self.per_minute == 0 {
            return Ok(());
        }
        let window = now_secs / 60;
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > 10_000 {
            map.retain(|_, (w, _)| *w == window);
        }
        let entry = map.entry(key.to_owned()).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        if entry.1 > self.per_minute {
            Err(60 - now_secs % 60)
        } else {
            Ok(())
        }
    }
}

/// The caller's address as seen by this service. Behind the reverse proxy the client sets nothing we
/// trust except what the proxy adds, so prefer `X-Real-IP` (set by the proxy) and otherwise the LAST
/// `X-Forwarded-For` entry (the one the proxy appended), never the first (which a client can forge).
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
    let real = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(ip) = real {
        return ip.to_owned();
    }
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    forwarded
        .map(str::to_owned)
        .unwrap_or_else(|| peer.ip().to_string())
}

pub(crate) fn bad_credentials() -> ApiError {
    ApiError::unauthenticated("wrong username or password")
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct LoginInput {
    username: String,
    password: String,
}

pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<LoginInput>,
) -> Result<Json<Value>, ApiError> {
    let ip = client_ip(&headers, peer);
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
    let username = input.username.trim();
    if username.is_empty()
        || username.len() > 64
        || input.password.is_empty()
        || input.password.len() > 1024
    {
        return Err(ApiError::invalid("give a username and a password"));
    }
    let normalized = normalize_username(username);
    let found = sqlx::query(&format!(
        "SELECT {OPERATOR_COLUMNS} FROM admin.operators WHERE username_normalized = $1"
    ))
    .bind(&normalized)
    .fetch_optional(&state.pool)
    .await?
    .map(|row| OperatorRow::from_row(&row));

    let Some(operator) = found else {
        // Spend the time a real check would, so an unknown name cannot be told apart by speed.
        let _ = sarvex_auth::verify_password(&input.password, &state.dummy_hash);
        let _ = audit::record(
            &state.pool,
            None,
            "operator.login_failed",
            "operator",
            &normalized,
            json!({"ip": ip, "reason": "unknown_user"}),
        )
        .await;
        return Err(bad_credentials());
    };
    let who = (&operator.operator_id, operator.username.as_str());
    if operator.status != "ACTIVE" {
        let _ = sarvex_auth::verify_password(&input.password, &state.dummy_hash);
        let _ = audit::record(
            &state.pool,
            Some(who),
            "operator.login_failed",
            "operator",
            &normalized,
            json!({"ip": ip, "reason": "disabled"}),
        )
        .await;
        return Err(bad_credentials());
    }
    if let Some(until) = operator.locked_until {
        if until > now {
            let wait = (until - now).num_seconds().max(1) as u64;
            let _ = audit::record(
                &state.pool,
                Some(who),
                "operator.login_blocked",
                "operator",
                &normalized,
                json!({"ip": ip, "reason": "locked"}),
            )
            .await;
            return Err(ApiError::too_many(
                "this account is locked after repeated wrong passwords; try again later",
                wait,
            ));
        }
    }

    if sarvex_auth::verify_password(&input.password, &operator.password_hash).is_err() {
        return Err(register_failure(&state, &operator, &ip, "wrong_password").await?);
    }

    // Second factor: the password alone does not open a session. Failed attempts are only cleared once
    // the code is right too, so guessing codes is bound by the same lockout as guessing passwords.
    if operator.totp_enabled {
        let (mfa_token, _) = issue_token_for(
            &state.cfg.jwt_secret,
            operator.operator_id,
            &operator.role,
            MFA_TTL_SECS,
            now,
            MFA_AUDIENCE,
        )?;
        let _ = audit::record(
            &state.pool,
            Some(who),
            "operator.login_password_ok",
            "operator",
            &normalized,
            json!({"ip": ip, "mfa": true}),
        )
        .await;
        return Ok(Json(
            json!({"mfa_required": true, "mfa_token": mfa_token, "expires_in": MFA_TTL_SECS}),
        ));
    }
    complete_login(&state, &operator, &ip, now, "password").await
}

/// Counts a wrong password or code in one atomic statement (parallel guesses cannot slip past the
/// counter), locks the account on the fifth, and returns the error to give the caller.
pub(crate) async fn register_failure(
    state: &AppState,
    operator: &OperatorRow,
    ip: &str,
    reason: &str,
) -> Result<ApiError, ApiError> {
    let who = (&operator.operator_id, operator.username.as_str());
    let row = sqlx::query(
        "UPDATE admin.operators SET \
           failed_attempts = CASE WHEN failed_attempts + 1 >= $2 THEN 0 ELSE failed_attempts + 1 END, \
           locked_until = CASE WHEN failed_attempts + 1 >= $2 THEN now() + make_interval(mins => $3) ELSE locked_until END, \
           updated_at = now() \
         WHERE operator_id = $1 \
         RETURNING failed_attempts, (failed_attempts = 0) AS just_locked",
    )
    .bind(operator.operator_id)
    .bind(MAX_FAILED_ATTEMPTS)
    .bind(LOCK_MINUTES as i32)
    .fetch_one(&state.pool)
    .await?;
    let just_locked: bool = row.get("just_locked");
    let attempts: i32 = row.get("failed_attempts");
    let detail = json!({"ip": ip, "reason": reason, "attempts_in_a_row": if just_locked { MAX_FAILED_ATTEMPTS } else { attempts }, "locked": just_locked});
    let _ = audit::record(
        &state.pool,
        Some(who),
        "operator.login_failed",
        "operator",
        &operator.username_key(),
        detail,
    )
    .await;
    Ok(if just_locked {
        ApiError::too_many(
            format!("too many wrong attempts: this account is locked for {LOCK_MINUTES} minutes"),
            (LOCK_MINUTES * 60) as u64,
        )
    } else {
        bad_credentials()
    })
}

/// Clears the failure counter, stamps the sign-in and hands out the session token.
pub(crate) async fn complete_login(
    state: &AppState,
    operator: &OperatorRow,
    ip: &str,
    now: DateTime<Utc>,
    method: &str,
) -> Result<Json<Value>, ApiError> {
    let who = (&operator.operator_id, operator.username.as_str());
    sqlx::query("UPDATE admin.operators SET failed_attempts = 0, locked_until = NULL, last_login_at = now(), updated_at = now() WHERE operator_id = $1")
        .bind(operator.operator_id)
        .execute(&state.pool)
        .await?;
    let (token, expires_at) = issue_token(
        &state.cfg.jwt_secret,
        operator.operator_id,
        &operator.role,
        state.cfg.jwt_ttl_secs,
        now,
    )?;
    let _ = audit::record(
        &state.pool,
        Some(who),
        "operator.login",
        "operator",
        &operator.username_key(),
        json!({"ip": ip, "method": method}),
    )
    .await;
    Ok(Json(
        json!({"token": token, "expires_at": expires_at.to_rfc3339(), "operator": operator.view()}),
    ))
}

pub async fn me(Operator(operator): Operator) -> Json<Value> {
    Json(json!({"operator": operator.view()}))
}

#[derive(Debug, Deserialize)]
pub struct PasswordInput {
    current_password: String,
    new_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<PasswordInput>,
) -> Result<Json<Value>, ApiError> {
    if sarvex_auth::verify_password(&input.current_password, &operator.password_hash).is_err() {
        return Err(ApiError::forbidden("the current password is not right"));
    }
    if let Some(problem) = password_problem(&input.new_password, &operator.username) {
        return Err(ApiError::invalid(problem));
    }
    if input.new_password == input.current_password {
        return Err(ApiError::invalid(
            "the new password must differ from the current one",
        ));
    }
    let hash = sarvex_auth::hash_password(&input.new_password).map_err(ApiError::internal)?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE admin.operators SET password_hash = $2, password_changed_at = now(), failed_attempts = 0, locked_until = NULL, updated_at = now() WHERE operator_id = $1")
        .bind(operator.operator_id)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Some((&operator.operator_id, operator.username.as_str())),
        "operator.password_change",
        "operator",
        &operator.username,
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"changed": true})))
}

// ---------------------------------------------------------------------------
// First owner
// ---------------------------------------------------------------------------

/// Usernames are 3-32 characters of a-z, 0-9, dot, dash and underscore.
pub fn username_problem(username: &str) -> Option<&'static str> {
    let name = normalize_username(username);
    if !(3..=32).contains(&name.len()) {
        return Some("the username must be 3 to 32 characters");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
    {
        return Some("the username may use only a-z, 0-9, dot, dash and underscore");
    }
    None
}

/// Creates the first OWNER from the bootstrap settings, only when no operator exists yet.
pub async fn bootstrap(pool: &PgPool, cfg: &Config) -> anyhow::Result<()> {
    let existing: i64 = sqlx::query_scalar("SELECT count(*) FROM admin.operators")
        .fetch_one(pool)
        .await?;
    if existing > 0 {
        if cfg.bootstrap_password.is_some() {
            tracing::warn!("ADMIN_BOOTSTRAP_PASSWORD is set but an operator already exists; remove it from the environment");
        }
        return Ok(());
    }
    let (Some(username), Some(password)) = (
        cfg.bootstrap_username.as_deref(),
        cfg.bootstrap_password.as_deref(),
    ) else {
        tracing::warn!("no operator exists and no bootstrap credentials are set: nobody can sign in to the admin panel");
        return Ok(());
    };
    if let Some(problem) = username_problem(username) {
        anyhow::bail!("ADMIN_BOOTSTRAP_USERNAME: {problem}");
    }
    if let Some(problem) = password_problem(password, username) {
        anyhow::bail!("ADMIN_BOOTSTRAP_PASSWORD: {problem}");
    }
    let hash = sarvex_auth::hash_password(password)?;
    let mut tx = pool.begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO admin.operators (username, username_normalized, display_name, role, password_hash) VALUES ($1, $2, $1, $3, $4) RETURNING operator_id",
    )
    .bind(username.trim())
    .bind(normalize_username(username))
    .bind(ROLE_OWNER)
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut *tx,
        Some((&id, username.trim())),
        "operator.bootstrap",
        "operator",
        username.trim(),
        json!({"role": ROLE_OWNER}),
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        username = username.trim(),
        "created the first owner; remove ADMIN_BOOTSTRAP_PASSWORD from the environment"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "unit-test-secret-unit-test-secret-1234";

    #[test]
    fn a_token_round_trips_and_carries_the_operator_and_role() {
        let id = Uuid::new_v4();
        let (token, expires) = issue_token(SECRET, id, "OWNER", 3_600, Utc::now()).unwrap();
        let claims = verify_token(SECRET, &token).unwrap();
        assert_eq!(claims.sub, id.to_string());
        assert_eq!(claims.role, "OWNER");
        assert_eq!(
            (claims.iss.as_str(), claims.aud.as_str()),
            (ISSUER, AUDIENCE)
        );
        assert_eq!(claims.exp, expires.timestamp());
    }

    #[test]
    fn a_token_signed_with_another_secret_or_expired_or_for_another_audience_is_refused() {
        let id = Uuid::new_v4();
        let (token, _) = issue_token(SECRET, id, "OWNER", 3_600, Utc::now()).unwrap();
        assert!(
            verify_token("another-secret-another-secret-another-1", &token).is_err(),
            "wrong secret"
        );
        let (expired, _) =
            issue_token(SECRET, id, "OWNER", 60, Utc::now() - Duration::hours(2)).unwrap();
        assert!(verify_token(SECRET, &expired).is_err(), "expired");
        // A trader token (different audience) must never open the admin API, even with the same secret.
        let trader = Claims {
            sub: id.to_string(),
            role: "user".into(),
            iss: "sarvex".into(),
            aud: "sarvex-client".into(),
            iat: 0,
            exp: Utc::now().timestamp() + 3_600,
        };
        let forged = encode(
            &Header::new(Algorithm::HS256),
            &trader,
            &EncodingKey::from_secret(SECRET.as_bytes()),
        )
        .unwrap();
        assert!(
            verify_token(SECRET, &forged).is_err(),
            "wrong issuer and audience"
        );
        assert!(verify_token(SECRET, "not.a.token").is_err());
        assert!(verify_token(SECRET, "").is_err());
    }

    #[test]
    fn bearer_headers_are_parsed_strictly() {
        let mut h = HeaderMap::new();
        assert!(bearer(&h).is_none());
        h.insert(header::AUTHORIZATION, "Bearer abc.def".parse().unwrap());
        assert_eq!(bearer(&h).as_deref(), Some("abc.def"));
        h.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert!(bearer(&h).is_none());
        h.insert(header::AUTHORIZATION, "Bearer ".parse().unwrap());
        assert!(bearer(&h).is_none());
    }

    #[test]
    fn password_rules() {
        assert!(password_problem("Sample-Passw0rd!x", "admin").is_none());
        assert!(password_problem("short1!", "admin").is_some(), "too short");
        assert!(
            password_problem(&"x".repeat(129), "admin").is_some(),
            "too long"
        );
        assert!(
            password_problem("MyAdmin-Password-9", "admin").is_some(),
            "contains the username"
        );
        assert!(
            password_problem("ADMIN-is-the-password", "admin").is_some(),
            "username in any case"
        );
        assert!(
            password_problem("aaaaaaaaaaaaaaaa", "admin").is_some(),
            "all the same character"
        );
        assert!(
            password_problem("correct horse battery staple", "admin").is_none(),
            "long passphrases are fine"
        );
    }

    #[test]
    fn username_rules() {
        assert!(username_problem("admin").is_none());
        assert!(username_problem("Ops.Lead-2").is_none());
        assert!(username_problem("ab").is_some());
        assert!(username_problem(&"a".repeat(33)).is_some());
        assert!(username_problem("has space").is_some());
        assert!(username_problem("emoji🙂name").is_some());
        assert_eq!(normalize_username("  Admin "), "admin");
    }

    #[test]
    fn the_limiter_allows_a_burst_then_blocks_until_the_minute_turns() {
        let limiter = LoginLimiter::new(3);
        for _ in 0..3 {
            assert!(limiter.check("1.2.3.4", 1_000).is_ok());
        }
        let retry = limiter.check("1.2.3.4", 1_000).unwrap_err();
        assert!((1..=60).contains(&retry));
        assert!(
            limiter.check("5.6.7.8", 1_000).is_ok(),
            "another address has its own budget"
        );
        assert!(
            limiter.check("1.2.3.4", 1_060).is_ok(),
            "a new minute starts clean"
        );
        assert!(
            LoginLimiter::new(0).check("x", 1).is_ok(),
            "zero disables the limit"
        );
    }

    #[test]
    fn the_client_address_trusts_the_proxy_not_the_client() {
        let peer: SocketAddr = "10.0.0.9:5000".parse().unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(client_ip(&h, peer), "10.0.0.9");
        // A client can put anything first in X-Forwarded-For; the proxy appends the real address last.
        h.insert("x-forwarded-for", "6.6.6.6, 203.0.113.7".parse().unwrap());
        assert_eq!(client_ip(&h, peer), "203.0.113.7");
        h.insert("x-real-ip", "198.51.100.4".parse().unwrap());
        assert_eq!(
            client_ip(&h, peer),
            "198.51.100.4",
            "X-Real-IP wins when the proxy sets it"
        );
    }
}
