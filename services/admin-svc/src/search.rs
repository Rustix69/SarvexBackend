//! `GET /admin/v1/search?q=` (plan step 21): one box that finds users, contracts, events, orders,
//! fills and API keys. Read-only. Text matches use escaped ILIKE; order and fill ids are exact.

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
}

const PER_KIND: i64 = 5;

fn like(q: &str) -> String {
    let escaped = q
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

pub async fn search(
    State(state): State<AppState>,
    _operator: Operator,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let q = query.q.unwrap_or_default();
    let q = q.trim();
    if q.chars().count() < 2 {
        return Err(ApiError::invalid("Type at least 2 characters."));
    }
    if q.chars().count() > 100 {
        return Err(ApiError::invalid("Search text is too long."));
    }
    let pat = like(q);
    let pool = &state.pool;

    let users = sqlx::query(
        "SELECT user_id, email FROM auth.users \
         WHERE user_id ILIKE $1 OR email ILIKE $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(&pat)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    let contracts = sqlx::query(
        "SELECT c.ticker, c.question, c.kind::text AS kind, c.state::text AS state \
         FROM refdata.contracts c WHERE c.ticker ILIKE $1 OR COALESCE(c.question,'') ILIKE $1 \
         ORDER BY c.updated_at DESC LIMIT $2",
    )
    .bind(&pat)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    let events = sqlx::query(
        "SELECT event_ticker, title, series_ticker FROM refdata.events \
         WHERE event_ticker ILIKE $1 OR title ILIKE $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(&pat)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    let orders = sqlx::query(
        "SELECT order_id, user_id, ticker, status FROM orders.orders \
         WHERE order_id = $1 OR client_order_id = $1 LIMIT $2",
    )
    .bind(q)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    let fills = sqlx::query(
        "SELECT fill_id, ticker, taker_order_id, maker_order_id, price_ticks, count \
         FROM orders.fills WHERE fill_id = $1 LIMIT $2",
    )
    .bind(q)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    // Only the public prefix is searched; the key hash is never selected.
    let keys = sqlx::query(
        "SELECT k.key_prefix, k.name, u.user_id, k.revoked_at IS NOT NULL AS revoked \
         FROM auth.api_keys k JOIN auth.users u ON u.subject_id = k.subject_id \
         WHERE k.key_prefix ILIKE $1 OR k.name ILIKE $1 ORDER BY k.created_at DESC LIMIT $2",
    )
    .bind(&pat)
    .bind(PER_KIND)
    .fetch_all(pool)
    .await?;

    Ok(Json(json!({
        "q": q,
        "users": users.iter().map(|r| json!({
            "user_id": r.get::<String, _>("user_id"),
            "email": r.get::<Option<String>, _>("email"),
        })).collect::<Vec<_>>(),
        "contracts": contracts.iter().map(|r| json!({
            "ticker": r.get::<String, _>("ticker"),
            "question": r.get::<Option<String>, _>("question"),
            "kind": r.get::<String, _>("kind"),
            "state": r.get::<Option<String>, _>("state"),
        })).collect::<Vec<_>>(),
        "events": events.iter().map(|r| json!({
            "event_ticker": r.get::<String, _>("event_ticker"),
            "title": r.get::<String, _>("title"),
            "series_ticker": r.get::<String, _>("series_ticker"),
        })).collect::<Vec<_>>(),
        "orders": orders.iter().map(|r| json!({
            "order_id": r.get::<String, _>("order_id"),
            "user_id": r.get::<String, _>("user_id"),
            "ticker": r.get::<String, _>("ticker"),
            "status": r.get::<String, _>("status"),
        })).collect::<Vec<_>>(),
        "fills": fills.iter().map(|r| json!({
            "fill_id": r.get::<String, _>("fill_id"),
            "ticker": r.get::<String, _>("ticker"),
            "taker_order_id": r.get::<String, _>("taker_order_id"),
            "maker_order_id": r.get::<String, _>("maker_order_id"),
            "price_ticks": r.get::<i64, _>("price_ticks"),
            "count": r.get::<i64, _>("count"),
        })).collect::<Vec<_>>(),
        "api_keys": keys.iter().map(|r| json!({
            "key_prefix": r.get::<String, _>("key_prefix"),
            "name": r.get::<String, _>("name"),
            "user_id": r.get::<String, _>("user_id"),
            "revoked": r.get::<bool, _>("revoked"),
        })).collect::<Vec<_>>(),
    })))
}
