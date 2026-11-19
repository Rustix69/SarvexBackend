//! Read-only contract catalog and detail (plan step 15).

use crate::{auth::Operator, error::ApiError, AppState};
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
pub struct ContractsQuery {
    state: Option<String>,
    kind: Option<String>,
    q: Option<String>,
    /// Only contracts whose close time is within this many hours (and still open for trading).
    closing_within_hours: Option<i64>,
    /// Only contracts past their close time that are still OPEN or HALTED.
    open_past_close: Option<bool>,
    /// `close_at` (default), `created_at`, `volume_24h` or `ticker`.
    sort: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

fn ts(v: Option<DateTime<Utc>>) -> Value {
    v.map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null)
}

pub async fn list(
    State(state): State<AppState>,
    _operator: Operator,
    Query(query): Query<ContractsQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(s) = query.state.as_deref() {
        if !matches!(
            s,
            "DRAFT"
                | "LISTED"
                | "OPEN"
                | "HALTED"
                | "CLOSED"
                | "RESOLVING"
                | "SETTLED"
                | "CANCELLED"
        ) {
            return Err(ApiError::invalid("unknown state"));
        }
    }
    if let Some(k) = query.kind.as_deref() {
        if !matches!(k, "BINARY" | "FUTURES") {
            return Err(ApiError::invalid("kind must be BINARY or FUTURES"));
        }
    }
    let sort = match query.sort.as_deref().unwrap_or("close_at") {
        "close_at" => "close_at ASC NULLS LAST",
        "created_at" => "created_at DESC",
        "volume_24h" => "volume_24h DESC",
        "ticker" => "ticker ASC",
        _ => {
            return Err(ApiError::invalid(
                "sort must be close_at, created_at, volume_24h or ticker",
            ))
        }
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let pattern = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            format!(
                "%{}%",
                s.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
    let sql = format!(
        "WITH page AS ( \
           SELECT c.ticker, c.event_ticker, c.series_ticker, c.kind::text AS kind, c.question, c.state::text AS state, \
                  c.open_at, c.close_at, c.created_at, count(*) OVER () AS total \
           FROM refdata.contracts c \
           WHERE ($1::text IS NULL OR c.state::text = $1) AND ($2::text IS NULL OR c.kind::text = $2) \
             AND ($3::text IS NULL OR c.ticker ILIKE $3 OR c.question ILIKE $3 OR c.event_ticker ILIKE $3) \
             AND ($4::bigint IS NULL OR (c.state = 'OPEN' AND c.close_at BETWEEN now() AND now() + make_interval(hours => $4::int))) \
             AND (NOT $5 OR (c.state IN ('OPEN','HALTED') AND c.close_at < now())) \
         ), stats AS ( \
           SELECT p.*, \
             COALESCE((SELECT sum(f.price_ticks * f.count) FROM orders.fills f WHERE f.ticker = p.ticker AND f.created_at > now() - interval '24 hours'), 0)::bigint AS volume_24h, \
             (SELECT count(*) FROM orders.fills f WHERE f.ticker = p.ticker AND f.created_at > now() - interval '24 hours') AS fills_24h, \
             (SELECT f.price_ticks FROM orders.fills f WHERE f.ticker = p.ticker ORDER BY f.global_seq DESC LIMIT 1) AS last_price_ticks, \
             (SELECT f.created_at FROM orders.fills f WHERE f.ticker = p.ticker ORDER BY f.global_seq DESC LIMIT 1) AS last_trade_at, \
             (SELECT count(*) FROM orders.orders o WHERE o.ticker = p.ticker AND o.status IN ('OPEN','PARTIAL')) AS open_orders, \
             (SELECT best_bid_ticks FROM admin.book_snapshots b WHERE b.ticker = p.ticker ORDER BY taken_at DESC LIMIT 1) AS best_bid, \
             (SELECT best_ask_ticks FROM admin.book_snapshots b WHERE b.ticker = p.ticker ORDER BY taken_at DESC LIMIT 1) AS best_ask \
           FROM page p \
         ) SELECT * FROM stats ORDER BY {sort}, ticker LIMIT $6 OFFSET $7"
    );
    let rows = sqlx::query(&sql)
        .bind(query.state.as_deref())
        .bind(query.kind.as_deref())
        .bind(pattern.as_deref())
        .bind(query.closing_within_hours.map(|h| h.clamp(1, 24 * 365)))
        .bind(query.open_past_close.unwrap_or(false))
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?;
    let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "ticker": r.get::<String, _>("ticker"),
                "event_ticker": r.get::<String, _>("event_ticker"),
                "series_ticker": r.get::<String, _>("series_ticker"),
                "kind": r.get::<String, _>("kind"),
                "question": r.get::<Option<String>, _>("question"),
                "state": r.get::<String, _>("state"),
                "open_at": ts(r.get("open_at")),
                "close_at": ts(r.get("close_at")),
                "volume_24h_ticks": r.get::<i64, _>("volume_24h"),
                "fills_24h": r.get::<i64, _>("fills_24h"),
                "last_price_ticks": r.get::<Option<i64>, _>("last_price_ticks"),
                "last_trade_at": ts(r.get("last_trade_at")),
                "open_orders": r.get::<i64, _>("open_orders"),
                "best_bid": r.get::<Option<i32>, _>("best_bid"),
                "best_ask": r.get::<Option<i32>, _>("best_ask"),
            })
        })
        .collect();
    Ok(Json(
        json!({"items": items, "total": total, "limit": limit, "offset": offset}),
    ))
}

pub async fn detail(
    State(state): State<AppState>,
    _operator: Operator,
    Path(ticker): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let pool = &state.pool;
    let c = sqlx::query(
        "SELECT to_jsonb(c.*) AS row, c.event_ticker FROM refdata.contracts c WHERE c.ticker = $1",
    )
    .bind(&ticker)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such contract"))?;
    let event_ticker: String = c.get("event_ticker");

    let history = sqlx::query(
        "SELECT old_state::text AS old_state, new_state::text AS new_state, reason, changed_by, changed_at \
         FROM refdata.contract_state_history WHERE ticker = $1 ORDER BY changed_at DESC LIMIT 50",
    )
    .bind(&ticker)
    .fetch_all(pool)
    .await?;
    let trades = sqlx::query(
        "SELECT price_ticks, count, maker_user_id, taker_user_id, created_at FROM orders.fills \
         WHERE ticker = $1 ORDER BY global_seq DESC LIMIT 50",
    )
    .bind(&ticker)
    .fetch_all(pool)
    .await?;
    let holders = sqlx::query(
        "SELECT user_id, net_qty FROM position.positions WHERE ticker = $1 AND net_qty <> 0 \
         ORDER BY abs(net_qty) DESC LIMIT 50",
    )
    .bind(&ticker)
    .fetch_all(pool)
    .await?;
    let candles = sqlx::query(
        "SELECT date_trunc('hour', created_at) AS hour, (array_agg(price_ticks ORDER BY global_seq))[1] AS open, \
                max(price_ticks) AS high, min(price_ticks) AS low, \
                (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS close, sum(count)::bigint AS volume \
         FROM orders.fills WHERE ticker = $1 AND created_at > now() - interval '48 hours' \
         GROUP BY 1 ORDER BY 1 DESC",
    )
    .bind(&ticker)
    .fetch_all(pool)
    .await?;
    let book = sqlx::query(
        "SELECT taken_at, best_bid_ticks, best_ask_ticks, bid_levels, ask_levels FROM admin.book_snapshots \
         WHERE ticker = $1 ORDER BY taken_at DESC LIMIT 1",
    )
    .bind(&ticker)
    .fetch_optional(pool)
    .await?;
    let resolution = sqlx::query(
        "SELECT status::text AS status, numeric_value, categorical_value, proposed_at, finalized_at, attestor_count, required_quorum \
         FROM oracle.resolutions WHERE event_ticker = $1",
    )
    .bind(&event_ticker)
    .fetch_optional(pool)
    .await?;
    let settlement = sqlx::query(
        "SELECT status, total_payout_micro_usdc, positions_settled, started_at, completed_at \
         FROM settlement.settlements WHERE ticker = $1",
    )
    .bind(&ticker)
    .fetch_optional(pool)
    .await?;

    Ok(Json(json!({
        "contract": c.get::<Value, _>("row"),
        "history": history.iter().map(|r| json!({
            "old_state": r.get::<Option<String>, _>("old_state"),
            "new_state": r.get::<String, _>("new_state"),
            "reason": r.get::<Option<String>, _>("reason"),
            "changed_by": r.get::<Option<String>, _>("changed_by"),
            "changed_at": ts(r.get("changed_at")),
        })).collect::<Vec<_>>(),
        "trades": trades.iter().map(|r| json!({
            "price_ticks": r.get::<i64, _>("price_ticks"),
            "count": r.get::<i64, _>("count"),
            "maker_user_id": r.get::<String, _>("maker_user_id"),
            "taker_user_id": r.get::<String, _>("taker_user_id"),
            "created_at": ts(r.get("created_at")),
        })).collect::<Vec<_>>(),
        "holders": holders.iter().map(|r| json!({
            "user_id": r.get::<String, _>("user_id"),
            "net_qty": r.get::<i64, _>("net_qty"),
        })).collect::<Vec<_>>(),
        "candles": candles.iter().map(|r| json!({
            "hour": ts(r.get("hour")),
            "open": r.get::<i64, _>("open"),
            "high": r.get::<i64, _>("high"),
            "low": r.get::<i64, _>("low"),
            "close": r.get::<i64, _>("close"),
            "volume": r.get::<i64, _>("volume"),
        })).collect::<Vec<_>>(),
        "book": book.map(|r| json!({
            "taken_at": ts(r.get("taken_at")),
            "best_bid": r.get::<Option<i32>, _>("best_bid_ticks"),
            "best_ask": r.get::<Option<i32>, _>("best_ask_ticks"),
            "bids": r.get::<Value, _>("bid_levels"),
            "asks": r.get::<Value, _>("ask_levels"),
        })),
        "resolution": resolution.map(|r| json!({
            "status": r.get::<String, _>("status"),
            "numeric_value": r.get::<Option<i64>, _>("numeric_value"),
            "categorical_value": r.get::<Option<String>, _>("categorical_value"),
            "proposed_at": ts(r.get("proposed_at")),
            "finalized_at": ts(r.get("finalized_at")),
            "attestors": format!("{}/{}", r.get::<i32, _>("attestor_count"), r.get::<i32, _>("required_quorum")),
        })),
        "settlement": settlement.map(|r| json!({
            "status": r.get::<String, _>("status"),
            "total_payout_micro_usdc": r.get::<i64, _>("total_payout_micro_usdc"),
            "positions_settled": r.get::<i32, _>("positions_settled"),
            "started_at": ts(r.get("started_at")),
            "completed_at": ts(r.get("completed_at")),
        })),
    })))
}
