//! Read-only order, fill and trigger-order explorer (plan step 17). Orders and fills page with a
//! keyset cursor (never OFFSET), so page 1,000 costs the same as page 1.

use crate::{auth::Operator, error::ApiError, users::ts, AppState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

#[derive(Debug, Default, Deserialize)]
pub struct OrdersQuery {
    user_id: Option<String>,
    ticker: Option<String>,
    status: Option<String>,
    /// 1 = YES, 2 = NO.
    side: Option<i32>,
    reject_code: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    /// Cursor: the `next` object of the previous page.
    before_ts: Option<DateTime<Utc>>,
    before_id: Option<String>,
    limit: Option<i64>,
}

fn clean(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub async fn orders(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<OrdersQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(s) = clean(&q.status) {
        if !matches!(
            s,
            "PENDING" | "OPEN" | "PARTIAL" | "FILLED" | "CANCELLED" | "REJECTED" | "EXPIRED"
        ) {
            return Err(ApiError::invalid("unknown status"));
        }
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT order_id, user_id, ticker, side, action, price_ticks, count, filled_count, status, reject_code, created_at \
         FROM orders.orders \
         WHERE ($1::text IS NULL OR user_id = $1) AND ($2::text IS NULL OR ticker = $2) \
           AND ($3::text IS NULL OR status = $3) AND ($4::int IS NULL OR side = $4) \
           AND ($5::text IS NULL OR reject_code = $5) \
           AND ($6::timestamptz IS NULL OR created_at >= $6) AND ($7::timestamptz IS NULL OR created_at <= $7) \
           AND ($8::timestamptz IS NULL OR (created_at, order_id) < ($8, $9)) \
         ORDER BY created_at DESC, order_id DESC LIMIT $10",
    )
    .bind(clean(&q.user_id))
    .bind(clean(&q.ticker))
    .bind(clean(&q.status))
    .bind(q.side)
    .bind(clean(&q.reject_code))
    .bind(q.from)
    .bind(q.to)
    .bind(q.before_ts)
    .bind(q.before_id.as_deref().unwrap_or(""))
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "order_id": r.get::<String, _>("order_id"),
                "user_id": r.get::<String, _>("user_id"),
                "ticker": r.get::<String, _>("ticker"),
                "side": r.get::<i32, _>("side"),
                "action": r.get::<i32, _>("action"),
                "price_ticks": r.get::<i64, _>("price_ticks"),
                "count": r.get::<i64, _>("count"),
                "filled_count": r.get::<i64, _>("filled_count"),
                "status": r.get::<String, _>("status"),
                "reject_code": r.get::<Option<String>, _>("reject_code"),
                "created_at": ts(r.get("created_at")),
            })
        })
        .collect();
    let next = if items.len() as i64 == limit {
        items
            .last()
            .map(|l| json!({"before_ts": l["created_at"], "before_id": l["order_id"]}))
    } else {
        None
    };
    Ok(Json(json!({"items": items, "next": next})))
}

pub async fn order_detail(
    State(state): State<AppState>,
    _operator: Operator,
    Path(order_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let pool = &state.pool;
    let order = sqlx::query(
        "SELECT to_jsonb(o.*) AS row, o.hold_id FROM orders.orders o WHERE o.order_id = $1",
    )
    .bind(&order_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such order"))?;
    let hold_id: Option<String> = order.get("hold_id");
    let fills = sqlx::query(
        "SELECT fill_id, ticker, price_ticks, count, maker_order_id = $1 AS was_maker, maker_user_id, taker_user_id, \
                maker_fee_micro_usdc, taker_fee_micro_usdc, posted, created_at \
         FROM orders.fills WHERE maker_order_id = $1 OR taker_order_id = $1 ORDER BY global_seq",
    )
    .bind(&order_id)
    .fetch_all(pool)
    .await?;
    let hold = match hold_id {
        Some(h) => {
            sqlx::query("SELECT to_jsonb(h.*) AS row FROM ledger.holds h WHERE hold_id = $1")
                .bind(h)
                .fetch_optional(pool)
                .await?
                .map(|r| r.get::<Value, _>("row"))
        }
        None => None,
    };
    Ok(Json(json!({
        "order": order.get::<Value, _>("row"),
        "hold": hold,
        "fills": fills.iter().map(|r| json!({
            "fill_id": r.get::<String, _>("fill_id"),
            "price_ticks": r.get::<i64, _>("price_ticks"),
            "count": r.get::<i64, _>("count"),
            "was_maker": r.get::<bool, _>("was_maker"),
            "maker_user_id": r.get::<String, _>("maker_user_id"),
            "taker_user_id": r.get::<String, _>("taker_user_id"),
            "maker_fee_micro_usdc": r.get::<i64, _>("maker_fee_micro_usdc"),
            "taker_fee_micro_usdc": r.get::<i64, _>("taker_fee_micro_usdc"),
            "posted": r.get::<bool, _>("posted"),
            "created_at": ts(r.get("created_at")),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct FillsQuery {
    user_id: Option<String>,
    ticker: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    /// Cursor: fills with a smaller sequence number than this.
    before_seq: Option<i64>,
    limit: Option<i64>,
}

pub async fn fills(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<FillsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT global_seq, fill_id, ticker, price_ticks, count, maker_user_id, taker_user_id, \
                maker_fee_micro_usdc + taker_fee_micro_usdc AS fees, created_at \
         FROM orders.fills \
         WHERE ($1::text IS NULL OR maker_user_id = $1 OR taker_user_id = $1) AND ($2::text IS NULL OR ticker = $2) \
           AND ($3::timestamptz IS NULL OR created_at >= $3) AND ($4::timestamptz IS NULL OR created_at <= $4) \
           AND ($5::bigint IS NULL OR global_seq < $5) \
         ORDER BY global_seq DESC LIMIT $6",
    )
    .bind(clean(&q.user_id))
    .bind(clean(&q.ticker))
    .bind(q.from)
    .bind(q.to)
    .bind(q.before_seq)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "seq": r.get::<i64, _>("global_seq"),
                "fill_id": r.get::<String, _>("fill_id"),
                "ticker": r.get::<String, _>("ticker"),
                "price_ticks": r.get::<i64, _>("price_ticks"),
                "count": r.get::<i64, _>("count"),
                "maker_user_id": r.get::<String, _>("maker_user_id"),
                "taker_user_id": r.get::<String, _>("taker_user_id"),
                "fees_micro_usdc": r.get::<i64, _>("fees"),
                "created_at": ts(r.get("created_at")),
            })
        })
        .collect();
    let next = if items.len() as i64 == limit {
        items.last().and_then(|l| l["seq"].as_i64())
    } else {
        None
    };
    Ok(Json(json!({"items": items, "next_before_seq": next})))
}

#[derive(Debug, Default, Deserialize)]
pub struct TriggerQuery {
    status: Option<String>,
    user_id: Option<String>,
    limit: Option<i64>,
}

pub async fn triggers(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<TriggerQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT to_jsonb(t.*) - 'order_json' AS row FROM orders.trigger_orders t \
         WHERE ($1::text IS NULL OR t.status = $1) AND ($2::text IS NULL OR t.user_id = $2) \
         ORDER BY t.created_at DESC LIMIT $3",
    )
    .bind(clean(&q.status))
    .bind(clean(&q.user_id))
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        json!({"items": rows.iter().map(|r| r.get::<Value, _>("row")).collect::<Vec<_>>()}),
    ))
}
