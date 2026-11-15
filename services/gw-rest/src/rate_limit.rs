//! Fixed-window, in-process rate limiter for the public REST API.
//!
//! Key: the bearer token / API key when present, otherwise the client IP (first `x-forwarded-for` hop, else the peer).
//! Internal callers (trade-bots on the docker network) reach gw-rest directly: no `x-forwarded-for` and a private or
//! loopback peer address, so they are exempt. Everything is tunable by env:
//!   RATE_LIMIT_PER_MIN (default 1200, 0 disables), RATE_LIMIT_WRITE_PER_MIN (default 240, for POST/PUT/DELETE/PATCH).
//!
//! Every limited response carries `X-RateLimit-Limit`, `X-RateLimit-Remaining`, `X-RateLimit-Reset`
//! (seconds until the window resets) and `X-RateLimit-Bucket` (`read` or `write`: the two budgets are
//! separate and the headers describe the one the request used). Remaining is read after the handler ran,
//! so a batch that charged extra units is already counted.
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use std::{
    collections::HashMap,
    env,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const WINDOW_SECS: u64 = 60;
const PRUNE_AT: usize = 50_000;

/// Handle a write route can use to charge extra units for the same caller, placed in the
/// request extensions by the middleware. Absent for callers the limiter exempts.
#[derive(Clone)]
pub struct RateCharge {
    limiter: Arc<RateLimiter>,
    key: String,
    limit: u32,
}

impl RateCharge {
    /// Charges `units` more (a batch already paid 1 as a request). `Err(retry_after_secs)` when
    /// the caller's window cannot take them; nothing is consumed in that case.
    pub fn extra(&self, units: u32) -> Result<(), u64> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match self.limiter.try_charge(&self.key, self.limit, now, units) {
            None => Ok(()),
            Some(retry) => Err(retry),
        }
    }
}

pub struct RateLimiter {
    read_limit: u32,
    write_limit: u32,
    windows: Mutex<HashMap<String, (u64, u32)>>,
}

impl RateLimiter {
    pub fn from_env() -> Arc<Self> {
        let get = |name: &str, default: u32| -> u32 {
            env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
        };
        Arc::new(Self {
            read_limit: get("RATE_LIMIT_PER_MIN", 1200),
            write_limit: get("RATE_LIMIT_WRITE_PER_MIN", 240),
            windows: Mutex::new(HashMap::new()),
        })
    }

    /// Charges `units` more against a key without consuming anything when they do not fit.
    /// Used by batch routes so that a batch of N orders costs N, not 1. Returns
    /// `Some(retry_after_secs)` when the batch must be rejected.
    pub fn try_charge(&self, key: &str, limit: u32, now: u64, units: u32) -> Option<u64> {
        if units == 0 || limit == 0 {
            return None;
        }
        let window = now / WINDOW_SECS;
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key.to_owned()).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        if entry.1.saturating_add(units) > limit {
            return Some(WINDOW_SECS - (now % WINDOW_SECS));
        }
        entry.1 += units;
        None
    }

    /// Units used so far in the window containing `now` (0 for a key not seen in it).
    fn used(&self, key: &str, now: u64) -> u32 {
        let window = now / WINDOW_SECS;
        let map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(key) {
            Some((w, used)) if *w == window => *used,
            _ => 0,
        }
    }

    /// Returns Some(retry_after_secs) when the request must be rejected.
    fn check(&self, key: String, limit: u32, now: u64) -> Option<u64> {
        let window = now / WINDOW_SECS;
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > PRUNE_AT {
            map.retain(|_, (w, _)| *w == window);
        }
        let entry = map.entry(key).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        if entry.1 > limit {
            Some(WINDOW_SECS - (now % WINDOW_SECS))
        } else {
            None
        }
    }
}

/// The `X-RateLimit-*` header values for a caller that has used `used` of `limit` units, `now` seconds
/// since the epoch. Remaining never goes below zero; reset is the whole seconds left in the window.
pub(crate) fn rate_headers(limit: u32, used: u32, now: u64, write: bool) -> [(&'static str, String); 4] {
    [
        ("x-ratelimit-limit", limit.to_string()),
        ("x-ratelimit-remaining", limit.saturating_sub(used).to_string()),
        ("x-ratelimit-reset", (WINDOW_SECS - (now % WINDOW_SECS)).to_string()),
        ("x-ratelimit-bucket", (if write { "write" } else { "read" }).to_owned()),
    ]
}

fn with_rate_headers(mut response: Response, limit: u32, used: u32, now: u64, write: bool) -> Response {
    for (name, value) in rate_headers(limit, used, now, write) {
        if let Ok(value) = header::HeaderValue::from_str(&value) {
            response.headers_mut().insert(header::HeaderName::from_static(name), value);
        }
    }
    response
}

fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

fn client_key(headers: &HeaderMap, peer: IpAddr) -> Option<String> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        return Some(format!("a:{auth}"));
    }
    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(format!("a:{key}"));
    }
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        let first = xff.split(',').next().unwrap_or("").trim();
        if !first.is_empty() {
            return Some(format!("ip:{first}"));
        }
    }
    if is_internal(peer) {
        return None;
    }
    Some(format!("ip:{peer}"))
}

pub async fn middleware(
    State(limiter): State<Arc<RateLimiter>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if limiter.read_limit == 0 || path == "/healthz" || path == "/readyz" {
        return next.run(request).await;
    }
    // Internal callers (no proxy header, private peer, no credentials) are exempt; bots authenticate, so check them by peer first.
    let internal_direct = is_internal(peer.ip()) && !request.headers().contains_key("x-forwarded-for");
    if internal_direct {
        return next.run(request).await;
    }
    let Some(key) = client_key(request.headers(), peer.ip()) else {
        return next.run(request).await;
    };
    let write = !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let (key, limit) = if write {
        (format!("w:{key}"), limiter.write_limit)
    } else {
        (format!("r:{key}"), limiter.read_limit)
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    match limiter.check(key.clone(), limit, now) {
        None => {
            if write {
                request.extensions_mut().insert(RateCharge { limiter: limiter.clone(), key: key.clone(), limit });
            }
            let response = next.run(request).await;
            // Read the usage after the handler: a batch route may have charged extra units.
            let after = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(now);
            with_rate_headers(response, limit, limiter.used(&key, after), after, write)
        }
        Some(retry) => with_rate_headers(
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry.to_string())],
                Json(json!({"error": {"code": "RATE_LIMITED", "message": "too many requests, slow down"}})),
            )
                .into_response(),
            limit,
            limit,
            now,
            write,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_is_charged_per_order_and_all_or_nothing() {
        let limiter = RateLimiter { read_limit: 1200, write_limit: 240, windows: Mutex::new(HashMap::new()) };
        let now = 1_000_000;
        // The request itself costs 1 (the middleware), then 19 more for a batch of 20.
        assert!(limiter.check("w:k".into(), 240, now).is_none());
        assert!(limiter.try_charge("w:k", 240, now, 19).is_none());
        // Eleven more batches of 20 fit (240 in total)...
        for _ in 0..11 {
            assert!(limiter.check("w:k".into(), 240, now).is_none());
            assert!(limiter.try_charge("w:k", 240, now, 19).is_none());
        }
        // ...and the thirteenth does not. Twelve batches a minute, not 240.
        assert!(limiter.check("w:k".into(), 240, now).is_some());
        // A batch that does not fit consumes nothing, so a smaller one still can.
        let small = RateLimiter { read_limit: 1200, write_limit: 10, windows: Mutex::new(HashMap::new()) };
        assert!(small.check("w:a".into(), 10, now).is_none());
        assert!(small.try_charge("w:a", 10, now, 19).is_some(), "20 orders do not fit in a limit of 10");
        assert!(small.try_charge("w:a", 10, now, 4).is_none(), "but 5 do, because the refused batch cost nothing");
        // A new minute starts clean.
        assert!(small.try_charge("w:a", 10, now + 60, 9).is_none());
        assert!(small.try_charge("w:a", 10, now, 0).is_none());
    }

    fn limiter(limit: u32) -> RateLimiter {
        RateLimiter { read_limit: limit, write_limit: limit, windows: Mutex::new(HashMap::new()) }
    }

    #[test]
    fn rejects_after_limit_and_resets_next_window() {
        let l = limiter(3);
        for _ in 0..3 {
            assert!(l.check("k".into(), 3, 120).is_none());
        }
        assert!(l.check("k".into(), 3, 121).is_some());
        assert!(l.check("other".into(), 3, 121).is_none());
        assert!(l.check("k".into(), 3, 180).is_none());
    }

    #[test]
    fn internal_ranges() {
        assert!(is_internal("172.18.0.5".parse().unwrap()));
        assert!(is_internal("127.0.0.1".parse().unwrap()));
        assert!(!is_internal("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn headers_report_remaining_and_time_to_reset() {
        let get = |h: &[(&str, String); 4], name: &str| h.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        // 100 s into the epoch: 40 s into the second window, so 20 s left in it.
        let h = rate_headers(240, 15, 100, true);
        assert_eq!(get(&h, "x-ratelimit-limit"), "240");
        assert_eq!(get(&h, "x-ratelimit-remaining"), "225");
        assert_eq!(get(&h, "x-ratelimit-reset"), "20");
        assert_eq!(get(&h, "x-ratelimit-bucket"), "write");
        // Over the limit never shows a negative number; the first second of a window resets in 60.
        let h = rate_headers(10, 25, 120, false);
        assert_eq!(get(&h, "x-ratelimit-remaining"), "0");
        assert_eq!(get(&h, "x-ratelimit-reset"), "60");
        assert_eq!(get(&h, "x-ratelimit-bucket"), "read");
    }

    #[test]
    fn used_counts_only_the_current_window_and_includes_batch_charges() {
        let l = limiter(100);
        assert_eq!(l.used("w:k", 1_000), 0, "an unseen key has used nothing");
        assert!(l.check("w:k".into(), 100, 1_000).is_none());
        assert!(l.try_charge("w:k", 100, 1_000, 19).is_none());
        assert_eq!(l.used("w:k", 1_000), 20, "one request plus a batch of 20 orders");
        assert_eq!(l.used("w:k", 1_000 + 60), 0, "a new window starts empty");
        assert_eq!(l.used("w:other", 1_000), 0);
    }

    #[test]
    fn a_limited_response_carries_the_headers() {
        let r = with_rate_headers(StatusCode::TOO_MANY_REQUESTS.into_response(), 240, 240, 100, true);
        assert_eq!(r.headers().get("x-ratelimit-remaining").unwrap(), "0");
        assert_eq!(r.headers().get("x-ratelimit-limit").unwrap(), "240");
        assert_eq!(r.headers().get("x-ratelimit-reset").unwrap(), "20");
        assert_eq!(r.headers().get("x-ratelimit-bucket").unwrap(), "write");
    }
}
