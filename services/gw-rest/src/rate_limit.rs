//! Fixed-window, in-process rate limiter for the public REST API.
//!
//! Key: the bearer token / API key when present, otherwise the client IP (first `x-forwarded-for` hop, else the peer).
//! Internal callers (trade-bots on the docker network) reach gw-rest directly: no `x-forwarded-for` and a private or
//! loopback peer address, so they are exempt. Everything is tunable by env:
//!   RATE_LIMIT_PER_MIN (default 1200, 0 disables), RATE_LIMIT_WRITE_PER_MIN (default 240, for POST/PUT/DELETE/PATCH).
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
    request: Request,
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
    match limiter.check(key, limit, now) {
        None => next.run(request).await,
        Some(retry) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, retry.to_string())],
            Json(json!({"error": {"code": "RATE_LIMITED", "message": "too many requests, slow down"}})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
