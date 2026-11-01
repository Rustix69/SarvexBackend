//! Minimal in-process Prometheus metrics: per-route HTTP request counts and latency histograms, rendered in the text
//! exposition format. No external dependency. Use `http_metrics` as an axum `route_layer` (so the matched route
//! pattern, not the raw path, is the label) and `render` from the `/metrics` handler.
use axum::{
    extract::{MatchedPath, Request},
    middleware::Next,
    response::Response,
};
use std::{
    collections::BTreeMap,
    fmt::Write,
    sync::{Mutex, OnceLock},
    time::Instant,
};

/// Upper bounds in seconds; a final +Inf bucket is implied.
const BUCKETS: [f64; 11] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

#[derive(Default, Clone)]
struct Histogram {
    buckets: [u64; BUCKETS.len()],
    count: u64,
    sum: f64,
}

type Key = (String, String, &'static str); // method, route, status class
static HTTP: OnceLock<Mutex<BTreeMap<Key, Histogram>>> = OnceLock::new();

fn table() -> &'static Mutex<BTreeMap<Key, Histogram>> {
    HTTP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn class(status: u16) -> &'static str {
    match status {
        200..=299 => "2xx",
        300..=399 => "3xx",
        400..=499 => "4xx",
        _ => "5xx",
    }
}

pub fn observe(method: &str, route: &str, status: u16, seconds: f64) {
    let mut map = table().lock().unwrap_or_else(|e| e.into_inner());
    let h = map.entry((method.to_owned(), route.to_owned(), class(status))).or_default();
    h.count += 1;
    h.sum += seconds;
    for (i, bound) in BUCKETS.iter().enumerate() {
        if seconds <= *bound {
            h.buckets[i] += 1;
        }
    }
}

pub async fn http_metrics(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".to_owned());
    let method = request.method().as_str().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    observe(&method, &route, response.status().as_u16(), started.elapsed().as_secs_f64());
    response
}

/// Prometheus text for the HTTP histograms plus the `up` gauge for `service`. Callers append their own gauges
/// (pool size, queue depth, ...) to the returned string.
pub fn render(service: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# HELP sarvex_service_up Service health state.\n# TYPE sarvex_service_up gauge\nsarvex_service_up{{service=\"{service}\"}} 1");
    let _ = writeln!(out, "# HELP sarvex_http_request_duration_seconds HTTP request latency by route.\n# TYPE sarvex_http_request_duration_seconds histogram");
    let map = table().lock().unwrap_or_else(|e| e.into_inner());
    for ((method, route, status), h) in map.iter() {
        let labels = format!("service=\"{service}\",method=\"{method}\",route=\"{route}\",status=\"{status}\"");
        for (i, bound) in BUCKETS.iter().enumerate() {
            let _ = writeln!(out, "sarvex_http_request_duration_seconds_bucket{{{labels},le=\"{bound}\"}} {}", h.buckets[i]);
        }
        let _ = writeln!(out, "sarvex_http_request_duration_seconds_bucket{{{labels},le=\"+Inf\"}} {}", h.count);
        let _ = writeln!(out, "sarvex_http_request_duration_seconds_sum{{{labels}}} {}", h.sum);
        let _ = writeln!(out, "sarvex_http_request_duration_seconds_count{{{labels}}} {}", h.count);
    }
    out
}

pub fn gauge(out: &mut String, name: &str, help: &str, labels: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge\n{name}{{{labels}}} {value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_is_cumulative_and_rendered() {
        observe("GET", "/t", 200, 0.02);
        observe("GET", "/t", 200, 0.3);
        observe("GET", "/t", 503, 0.001);
        let text = render("svc");
        assert!(text.contains("route=\"/t\",status=\"2xx\",le=\"0.025\"} 1"));
        assert!(text.contains("route=\"/t\",status=\"2xx\",le=\"0.5\"} 2"));
        assert!(text.contains("route=\"/t\",status=\"2xx\",le=\"+Inf\"} 2"));
        assert!(text.contains("status=\"5xx\"}") && text.contains("_count{service=\"svc\",method=\"GET\",route=\"/t\",status=\"5xx\"} 1"));
    }
}
