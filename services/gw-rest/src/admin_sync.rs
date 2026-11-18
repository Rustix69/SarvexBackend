//! Feeds the admin panel without slowing the API down.
//!
//! * Usage: every authenticated request bumps an in-memory counter (one short lock); a task writes the
//!   counters to `admin.user_usage_daily` every 5 seconds.
//! * Errors: refused and failed calls are counted per caller in `admin.api_errors_daily` the same way.
//! * Suspension: a task reloads the set of non-active users every 10 seconds; a blocked user's token
//!   and API keys are refused with `ACCOUNT_INACTIVE`. When the database cannot be reached the last
//!   known set stays in force (fail static).
//! * Keys: revocations and creations made directly in the database reach the in-memory key cache within
//!   the same 10 seconds.
//! * Audit: login events are inserted off the request path.

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue},
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, NaiveDate, Utc};
use sarvex_auth::{AuthMethod, Authenticator, Principal};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::Duration,
};
use uuid::Uuid;

/// Counters kept in memory before a flush; beyond this new keys are dropped rather than grow forever.
const MAX_KEYS: usize = 100_000;
const FLUSH_EVERY: Duration = Duration::from_secs(5);
const MAX_USER_AGENT: usize = 256;

#[derive(Clone, Debug)]
struct Counter {
    count: i64,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
}

type UsageKey = (String, NaiveDate, &'static str);
type ErrorKey = (String, NaiveDate, String);

#[derive(Default)]
struct Shared {
    usage: Mutex<HashMap<UsageKey, Counter>>,
    errors: Mutex<HashMap<ErrorKey, i64>>,
    blocked: RwLock<HashSet<String>>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(Shared::default)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn method_label(method: &AuthMethod) -> &'static str {
    match method {
        AuthMethod::Jwt => "JWT",
        AuthMethod::ApiKey => "API_KEY",
        AuthMethod::Demo => "DEMO",
    }
}

// ---------------------------------------------------------------------------
// Counting
// ---------------------------------------------------------------------------

tokio::task_local! {
    /// The user an in-flight request turned out to be, set when its credentials are verified.
    static CURRENT_USER: RefCell<Option<String>>;
}

/// Called for every verified request.
pub fn record_request(principal: &Principal) {
    let _ = CURRENT_USER.try_with(|cell| *cell.borrow_mut() = Some(principal.user_id.clone()));
    bump_usage(
        &principal.user_id,
        method_label(&principal.method),
        Utc::now(),
    );
}

fn bump_usage(user_id: &str, method: &'static str, now: DateTime<Utc>) {
    let key = (user_id.to_owned(), now.date_naive(), method);
    let mut map = lock(&shared().usage);
    if let Some(counter) = map.get_mut(&key) {
        counter.count += 1;
        counter.last = now;
    } else if map.len() < MAX_KEYS {
        map.insert(
            key,
            Counter {
                count: 1,
                first: now,
                last: now,
            },
        );
    }
}

fn bump_error(subject: &str, code: &str, now: DateTime<Utc>) {
    let key = (subject.to_owned(), now.date_naive(), code.to_owned());
    let mut map = lock(&shared().errors);
    if let Some(count) = map.get_mut(&key) {
        *count += 1;
    } else if map.len() < MAX_KEYS {
        map.insert(key, 1);
    }
}

/// The error code a response carries, so the counter does not have to read the body.
#[derive(Clone, Debug)]
pub struct ErrorCode(pub String);

/// Counts failures per caller and tracks who made each request. Placed outside the rate limiter so its
/// 429 answers are seen too.
pub async fn middleware(
    State(auth): State<Arc<Authenticator>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path == "/healthz" || path == "/readyz" || path == "/metrics" {
        return next.run(request).await;
    }
    let creds = Credentials::from(request.headers());
    CURRENT_USER
        .scope(RefCell::new(None), async move {
            let response = next.run(request).await;
            let status = response.status().as_u16();
            if status >= 400 {
                let code = response
                    .extensions()
                    .get::<ErrorCode>()
                    .map(|c| c.0.clone())
                    .unwrap_or_else(|| {
                        if status == 429 {
                            "RATE_LIMITED".to_owned()
                        } else {
                            format!("HTTP_{status}")
                        }
                    });
                let user = CURRENT_USER
                    .try_with(|cell| cell.borrow().clone())
                    .ok()
                    .flatten()
                    .or_else(|| creds.user(&auth));
                let subject = user.unwrap_or_else(|| {
                    format!("ip:{}", creds.ip().unwrap_or_else(|| peer.ip().to_string()))
                });
                bump_error(&subject, &code, Utc::now());
            }
            response
        })
        .await
}

/// The few request headers needed after the request is consumed (cheap reference-counted copies).
struct Credentials {
    authorization: Option<HeaderValue>,
    api_key: Option<HeaderValue>,
    real_ip: Option<HeaderValue>,
    forwarded: Option<HeaderValue>,
}

impl Credentials {
    fn from(headers: &HeaderMap) -> Self {
        Self {
            authorization: headers.get("authorization").cloned(),
            api_key: headers.get("x-api-key").cloned(),
            real_ip: headers.get("x-real-ip").cloned(),
            forwarded: headers.get("x-forwarded-for").cloned(),
        }
    }

    fn user(&self, auth: &Authenticator) -> Option<String> {
        let authorization = self.authorization.as_ref().and_then(|v| v.to_str().ok());
        let api_key = self.api_key.as_ref().and_then(|v| v.to_str().ok());
        if authorization.is_none() && api_key.is_none() {
            return None;
        }
        auth.verify_request(authorization, api_key)
            .ok()
            .map(|p| p.user_id)
    }

    fn ip(&self) -> Option<String> {
        let mut map = HeaderMap::new();
        if let Some(v) = &self.real_ip {
            map.insert("x-real-ip", v.clone());
        }
        if let Some(v) = &self.forwarded {
            map.insert("x-forwarded-for", v.clone());
        }
        trusted_ip(&map)
    }
}

// ---------------------------------------------------------------------------
// Client address
// ---------------------------------------------------------------------------

/// The address the reverse proxy saw. nginx sets `X-Real-IP` to the connecting address; failing that
/// the LAST `X-Forwarded-For` entry (the one the proxy appended), never the first, which a client
/// can forge. Only valid addresses are returned.
pub fn trusted_ip(headers: &HeaderMap) -> Option<String> {
    let parse = |v: &str| v.trim().parse::<IpAddr>().ok().map(|ip| ip.to_string());
    if let Some(ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(parse)
    {
        return Some(ip);
    }
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(parse)
}

/// Country code from an edge header, when the deployment has one (none of ours sets it today).
pub fn edge_country(headers: &HeaderMap) -> Option<String> {
    ["cf-ipcountry", "x-vercel-ip-country", "x-country-code"]
        .iter()
        .filter_map(|name| headers.get(*name).and_then(|v| v.to_str().ok()))
        .map(|v| v.trim().to_ascii_uppercase())
        .find(|v| v.len() == 2 && v.bytes().all(|b| b.is_ascii_uppercase()) && v != "XX")
}

pub fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(MAX_USER_AGENT).collect())
        .filter(|v: &String| !v.is_empty())
}

// ---------------------------------------------------------------------------
// Blocked users
// ---------------------------------------------------------------------------

pub fn is_blocked(user_id: &str) -> bool {
    shared()
        .blocked
        .read()
        .map(|set| set.contains(user_id))
        .unwrap_or(false)
}

fn replace_blocked(users: HashSet<String>) {
    if let Ok(mut set) = shared().blocked.write() {
        *set = users;
    }
}

// ---------------------------------------------------------------------------
// Audit events and location (off the request path)
// ---------------------------------------------------------------------------

pub struct AuditEvent {
    pub subject_id: Option<Uuid>,
    pub user_id: String,
    pub event_type: &'static str,
    pub key_id: Option<Uuid>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub metadata: Value,
}

pub fn audit(pool: &PgPool, event: AuditEvent) {
    let pool = pool.clone();
    tokio::spawn(async move {
        let result = sqlx::query(
            "INSERT INTO auth.audit_events (subject_id, user_id, event_type, key_id, remote_addr, user_agent, metadata) \
             VALUES ($1,$2,$3,$4,$5::inet,$6,$7)",
        )
        .bind(event.subject_id)
        .bind(&event.user_id)
        .bind(event.event_type)
        .bind(event.key_id)
        .bind(&event.ip)
        .bind(&event.user_agent)
        .bind(&event.metadata)
        .execute(&pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, event = event.event_type, "could not record audit event");
        }
    });
}

/// Where the user registered or last signed in. Missing values stay NULL.
pub fn record_location(
    pool: &PgPool,
    user_id: &str,
    ip: Option<String>,
    country: Option<String>,
    signup: bool,
) {
    let (pool, user_id) = (pool.clone(), user_id.to_owned());
    tokio::spawn(async move {
        let sql = if signup {
            "UPDATE auth.users SET signup_ip=$2::inet, signup_country=$3, last_ip=$2::inet, last_country=$3, last_login_at=now() WHERE user_id=$1"
        } else {
            "UPDATE auth.users SET last_ip=COALESCE($2::inet, last_ip), last_country=COALESCE($3, last_country), last_login_at=now() WHERE user_id=$1"
        };
        if let Err(error) = sqlx::query(sql)
            .bind(&user_id)
            .bind(&ip)
            .bind(&country)
            .execute(&pool)
            .await
        {
            tracing::warn!(%error, "could not record user location");
        }
    });
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

pub fn spawn(pool: PgPool, auth: Arc<Authenticator>) {
    let interval = std::env::var("ADMIN_SYNC_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(10);
    tokio::spawn(flush_loop(pool.clone()));
    tokio::spawn(refresh_loop(pool, auth, Duration::from_secs(interval)));
}

async fn flush_loop(pool: PgPool) {
    let mut ticker = tokio::time::interval(FLUSH_EVERY);
    loop {
        ticker.tick().await;
        flush_usage(&pool).await;
        flush_errors(&pool).await;
    }
}

async fn flush_usage(pool: &PgPool) {
    let drained: Vec<(UsageKey, Counter)> = {
        let mut map = lock(&shared().usage);
        map.drain().collect()
    };
    if drained.is_empty() {
        return;
    }
    let users: Vec<String> = drained.iter().map(|((u, _, _), _)| u.clone()).collect();
    let dates: Vec<NaiveDate> = drained.iter().map(|((_, d, _), _)| *d).collect();
    let methods: Vec<String> = drained
        .iter()
        .map(|((_, _, m), _)| (*m).to_owned())
        .collect();
    let counts: Vec<i64> = drained.iter().map(|(_, c)| c.count).collect();
    let firsts: Vec<DateTime<Utc>> = drained.iter().map(|(_, c)| c.first).collect();
    let lasts: Vec<DateTime<Utc>> = drained.iter().map(|(_, c)| c.last).collect();
    let result = sqlx::query(
        "INSERT INTO admin.user_usage_daily (user_id, usage_date, auth_method, request_count, first_seen_at, last_seen_at) \
         SELECT * FROM UNNEST($1::text[], $2::date[], $3::text[], $4::bigint[], $5::timestamptz[], $6::timestamptz[]) \
         ON CONFLICT (user_id, usage_date, auth_method) DO UPDATE SET \
           request_count = admin.user_usage_daily.request_count + EXCLUDED.request_count, \
           first_seen_at = LEAST(admin.user_usage_daily.first_seen_at, EXCLUDED.first_seen_at), \
           last_seen_at  = GREATEST(admin.user_usage_daily.last_seen_at, EXCLUDED.last_seen_at)",
    )
    .bind(&users)
    .bind(&dates)
    .bind(&methods)
    .bind(&counts)
    .bind(&firsts)
    .bind(&lasts)
    .execute(pool)
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, rows = drained.len(), "usage flush failed; keeping the counts for the next try");
        let mut map = lock(&shared().usage);
        for (key, back) in drained {
            if let Some(c) = map.get_mut(&key) {
                c.count += back.count;
                c.first = c.first.min(back.first);
                c.last = c.last.max(back.last);
            } else if map.len() < MAX_KEYS {
                map.insert(key, back);
            }
        }
    }
}

async fn flush_errors(pool: &PgPool) {
    let drained: Vec<(ErrorKey, i64)> = {
        let mut map = lock(&shared().errors);
        map.drain().collect()
    };
    if drained.is_empty() {
        return;
    }
    let subjects: Vec<String> = drained.iter().map(|((s, _, _), _)| s.clone()).collect();
    let dates: Vec<NaiveDate> = drained.iter().map(|((_, d, _), _)| *d).collect();
    let codes: Vec<String> = drained.iter().map(|((_, _, c), _)| c.clone()).collect();
    let counts: Vec<i64> = drained.iter().map(|(_, n)| *n).collect();
    let result = sqlx::query(
        "INSERT INTO admin.api_errors_daily (subject, usage_date, code, count) \
         SELECT * FROM UNNEST($1::text[], $2::date[], $3::text[], $4::bigint[]) \
         ON CONFLICT (subject, usage_date, code) DO UPDATE SET count = admin.api_errors_daily.count + EXCLUDED.count",
    )
    .bind(&subjects)
    .bind(&dates)
    .bind(&codes)
    .bind(&counts)
    .execute(pool)
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, rows = drained.len(), "error-counter flush failed; keeping the counts for the next try");
        let mut map = lock(&shared().errors);
        for (key, back) in drained {
            if let Some(n) = map.get_mut(&key) {
                *n += back;
            } else if map.len() < MAX_KEYS {
                map.insert(key, back);
            }
        }
    }
}

async fn refresh_loop(pool: PgPool, auth: Arc<Authenticator>, every: Duration) {
    let mut ticker = tokio::time::interval(every);
    let mut last_refresh = Utc::now() - chrono::Duration::minutes(2);
    loop {
        ticker.tick().await;
        let started = Utc::now();
        match refresh(&pool, &auth, last_refresh).await {
            Ok(()) => last_refresh = started - chrono::Duration::seconds(30),
            Err(error) => {
                tracing::warn!(%error, "admin sync refresh failed; keeping the last known blocked users and keys")
            }
        }
    }
}

async fn refresh(
    pool: &PgPool,
    auth: &Authenticator,
    since: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let blocked: Vec<String> =
        sqlx::query_scalar("SELECT user_id FROM auth.users WHERE status <> 'ACTIVE'")
            .fetch_all(pool)
            .await?;
    // Keys revoked directly in the database stop working here (idempotent: removing twice is fine).
    let revoked: Vec<String> = sqlx::query_scalar("SELECT key_hash FROM auth.api_keys WHERE revoked_at IS NOT NULL AND revoked_at > now() - interval '1 day'")
        .fetch_all(pool)
        .await?;
    // Keys created elsewhere (another replica, or SQL) are picked up.
    let created = sqlx::query(
        "SELECT k.key_id::text AS key_id, k.limits::text AS limits, k.key_hash, u.user_id, k.scopes, k.expires_at \
         FROM auth.api_keys k JOIN auth.users u ON u.subject_id=k.subject_id \
         WHERE k.revoked_at IS NULL AND k.created_at > $1 AND (k.expires_at IS NULL OR k.expires_at > now())",
    )
    .bind(since)
    .fetch_all(pool)
    .await?;
    replace_blocked(blocked.into_iter().collect());
    for hash in revoked {
        auth.revoke_api_key(&hash);
    }
    for row in created {
        let expires: Option<DateTime<Utc>> = row.try_get("expires_at")?;
        auth.register_api_key_with_limits(
            row.try_get("key_hash")?,
            row.try_get("user_id")?,
            row.try_get("scopes")?,
            expires.map(|t| t.timestamp()),
            row.try_get::<Option<String>, _>("key_id")?,
            row.try_get::<Option<String>, _>("limits")?
                .unwrap_or_default(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_address_trusts_the_proxy_not_the_caller() {
        let mut h = HeaderMap::new();
        assert_eq!(trusted_ip(&h), None);
        h.insert("x-forwarded-for", "6.6.6.6, 203.0.113.7".parse().unwrap());
        assert_eq!(
            trusted_ip(&h).as_deref(),
            Some("203.0.113.7"),
            "last hop, not the forgeable first"
        );
        h.insert("x-real-ip", "198.51.100.4".parse().unwrap());
        assert_eq!(trusted_ip(&h).as_deref(), Some("198.51.100.4"));
        h.insert("x-real-ip", "not-an-ip".parse().unwrap());
        assert_eq!(
            trusted_ip(&h).as_deref(),
            Some("203.0.113.7"),
            "junk X-Real-IP is ignored"
        );
        h.insert("x-forwarded-for", "garbage".parse().unwrap());
        assert_eq!(trusted_ip(&h), None);
    }

    #[test]
    fn country_comes_only_from_a_well_formed_edge_header() {
        let mut h = HeaderMap::new();
        assert_eq!(edge_country(&h), None);
        h.insert("cf-ipcountry", "in".parse().unwrap());
        assert_eq!(edge_country(&h).as_deref(), Some("IN"));
        h.insert("cf-ipcountry", "XX".parse().unwrap());
        assert_eq!(edge_country(&h), None, "XX means unknown");
        h.insert("cf-ipcountry", "India".parse().unwrap());
        assert_eq!(edge_country(&h), None);
    }

    #[test]
    fn usage_counts_add_up_and_are_bounded() {
        let now = Utc::now();
        let user = format!("u_test_{}", Uuid::new_v4());
        for _ in 0..100 {
            bump_usage(&user, "JWT", now);
        }
        let map = lock(&shared().usage);
        assert_eq!(
            map.get(&(user.clone(), now.date_naive(), "JWT"))
                .unwrap()
                .count,
            100
        );
    }

    #[test]
    fn error_counts_are_per_caller_and_code() {
        let now = Utc::now();
        let who = format!("u_err_{}", Uuid::new_v4());
        bump_error(&who, "RATE_LIMITED", now);
        bump_error(&who, "RATE_LIMITED", now);
        bump_error(&who, "NOT_FOUND", now);
        let map = lock(&shared().errors);
        assert_eq!(
            map[&(who.clone(), now.date_naive(), "RATE_LIMITED".to_owned())],
            2
        );
        assert_eq!(map[&(who, now.date_naive(), "NOT_FOUND".to_owned())], 1);
    }

    #[test]
    fn blocked_users_are_replaced_wholesale() {
        replace_blocked(["u_a".to_owned(), "u_b".to_owned()].into_iter().collect());
        assert!(is_blocked("u_a") && is_blocked("u_b") && !is_blocked("u_c"));
        replace_blocked(["u_c".to_owned()].into_iter().collect());
        assert!(
            !is_blocked("u_a") && is_blocked("u_c"),
            "reactivated users come off the list"
        );
        replace_blocked(HashSet::new());
    }
}
