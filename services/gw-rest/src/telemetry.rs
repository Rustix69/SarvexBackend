//! `POST /v1/telemetry`: product analytics events from the web app, for the operators' dashboard.
//!
//! Public (visitors are not signed in), so it is strict: a fixed list of event names, ids and tickers in a
//! fixed alphabet, properties limited to numbers, booleans and short plain tokens. Anything else is dropped
//! silently: free text, and with it anything personal, never reaches the database. The row's user is set
//! only when the request carries a valid token. Rows are written off the request path.

use crate::{admin_sync, error_response, AppState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub const MAX_BATCH: usize = 50;
const MAX_PROPS: usize = 10;

const EVENTS: &[&str] = &[
    "page_view",
    "market_view",
    "search",
    "trade_ticket_open",
    "order_submit",
    "order_result",
    "signup_start",
    "signup_complete",
    "login",
    "api_docs_view",
    "deposit_click",
    "market_request_submit",
];

#[derive(Debug, Deserialize)]
pub struct Batch {
    #[serde(default)]
    events: Vec<RawEvent>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RawEvent {
    event: String,
    anon_id: String,
    session_id: String,
    path: Option<String>,
    ticker: Option<String>,
    #[serde(default)]
    props: Value,
}

#[derive(Debug, PartialEq)]
pub struct CleanEvent {
    pub event: String,
    pub anon_id: String,
    pub session_id: String,
    pub path: Option<String>,
    pub ticker: Option<String>,
    pub props: Value,
}

fn id_ok(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn token_ok(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn clean_path(path: &str) -> Option<String> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    (path.starts_with('/') && path.len() <= 200 && path.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| path.to_owned())
}

fn clean_props(props: &Value) -> Value {
    let mut out = Map::new();
    if let Value::Object(map) = props {
        for (key, value) in map.iter().take(MAX_PROPS) {
            if !token_ok(key, 32) || key.contains(['.', ':', '-']) {
                continue;
            }
            let keep = match value {
                Value::Bool(_) => true,
                Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
                Value::String(text) => token_ok(text, 40),
                _ => false,
            };
            if keep {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// `None` when the event is not one we accept.
pub fn clean(raw: &RawEvent) -> Option<CleanEvent> {
    if !EVENTS.contains(&raw.event.as_str()) || !id_ok(&raw.anon_id) || !id_ok(&raw.session_id) {
        return None;
    }
    let ticker = match raw.ticker.as_deref() {
        None | Some("") => None,
        Some(t) if token_ok(t, 40) => Some(t.to_owned()),
        Some(_) => None,
    };
    Some(CleanEvent {
        event: raw.event.clone(),
        anon_id: raw.anon_id.clone(),
        session_id: raw.session_id.clone(),
        path: raw.path.as_deref().and_then(clean_path),
        ticker,
        props: clean_props(&raw.props),
    })
}

pub async fn ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(batch): Json<Batch>,
) -> Response {
    if batch.events.len() > MAX_BATCH {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "at most 50 events per request",
        );
    }
    let events: Vec<CleanEvent> = batch.events.iter().filter_map(clean).collect();
    let accepted = events.len();
    if accepted > 0 {
        let user_id = batch
            .token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && t.len() < 4096)
            .and_then(|t| {
                state
                    .auth
                    .verify_request(Some(&format!("Bearer {t}")), None)
                    .ok()
            })
            .map(|p| p.user_id);
        let country = admin_sync::edge_country(&headers);
        let agent = admin_sync::user_agent(&headers);
        let pool = state.pool.clone();
        tokio::spawn(async move {
            let col = |f: fn(&CleanEvent) -> String| events.iter().map(f).collect::<Vec<String>>();
            let opt = |f: fn(&CleanEvent) -> Option<String>| {
                events.iter().map(f).collect::<Vec<Option<String>>>()
            };
            let props: Vec<Value> = events.iter().map(|e| e.props.clone()).collect();
            let result = sqlx::query(
                "INSERT INTO admin.web_events (anon_id, user_id, session_id, event, path, ticker, props, country, user_agent) \
                 SELECT a, $1, s, e, p, t, pr, $2, $3 FROM UNNEST($4::text[], $5::text[], $6::text[], $7::text[], $8::text[], $9::jsonb[]) AS x(a, s, e, p, t, pr)",
            )
            .bind(&user_id)
            .bind(&country)
            .bind(&agent)
            .bind(col(|e| e.anon_id.clone()))
            .bind(col(|e| e.session_id.clone()))
            .bind(col(|e| e.event.clone()))
            .bind(opt(|e| e.path.clone()))
            .bind(opt(|e| e.ticker.clone()))
            .bind(&props)
            .execute(&pool)
            .await;
            if let Err(error) = result {
                tracing::warn!(%error, "could not store web events");
            }
        });
    }
    (StatusCode::ACCEPTED, Json(json!({"accepted": accepted}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(event: &str) -> RawEvent {
        RawEvent {
            event: event.into(),
            anon_id: "abcdef0123456789".into(),
            session_id: "0123456789abcdef".into(),
            path: Some("/terminal/SX-X?utm=1#top".into()),
            ticker: Some("SX-FEDDEC-26OCT-H25".into()),
            props: json!({"status": "FILLED", "count": 3, "ok": true}),
        }
    }

    #[test]
    fn a_good_event_is_kept_and_its_path_loses_the_query() {
        let e = clean(&raw("market_view")).unwrap();
        assert_eq!(e.path.as_deref(), Some("/terminal/SX-X"));
        assert_eq!(e.ticker.as_deref(), Some("SX-FEDDEC-26OCT-H25"));
        assert_eq!(e.props, json!({"status": "FILLED", "count": 3, "ok": true}));
    }

    #[test]
    fn unknown_events_and_bad_ids_are_dropped() {
        assert!(clean(&raw("keylogger")).is_none());
        let mut r = raw("page_view");
        r.anon_id = "short".into();
        assert!(clean(&r).is_none());
        let mut r = raw("page_view");
        r.session_id = "has space in it!!".into();
        assert!(clean(&r).is_none());
    }

    #[test]
    fn free_text_never_gets_through() {
        let mut r = raw("search");
        r.props = json!({"query": "my email is a@b.com", "query_length": 19, "nested": {"a": 1}, "list": [1], "ok name": "x", "note": "two words", "fine": "ABC-1"});
        let e = clean(&r).unwrap();
        assert_eq!(e.props, json!({"query_length": 19, "fine": "ABC-1"}));
        r.ticker = Some("bad ticker with spaces".into());
        r.path = Some("no-leading-slash".into());
        let e = clean(&r).unwrap();
        assert_eq!((e.ticker, e.path), (None, None));
    }

    #[test]
    fn at_most_ten_properties_are_kept() {
        let mut r = raw("page_view");
        r.props = Value::Object((0..30).map(|i| (format!("k{i}"), json!(i))).collect());
        assert_eq!(
            clean(&r).unwrap().props.as_object().unwrap().len(),
            MAX_PROPS
        );
    }
}
