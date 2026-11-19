//! Read-only settlement records (plan step 18).

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    status: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
}

fn like(q: &Option<String>) -> Option<String> {
    q.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            format!(
                "%{}%",
                s.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        })
}

fn check_status(s: &Option<String>) -> Result<Option<&str>, ApiError> {
    match s.as_deref().filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v @ ("PENDING" | "POSTING" | "COMPLETED" | "FAILED")) => Ok(Some(v)),
        Some(_) => Err(ApiError::invalid(
            "status must be PENDING, POSTING, COMPLETED or FAILED",
        )),
    }
}

pub async fn settlements(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = check_status(&q.status)?;
    let rows = sqlx::query(
        "SELECT to_jsonb(s.*) AS row FROM settlement.settlements s \
         WHERE ($1::text IS NULL OR s.status = $1) AND ($2::text IS NULL OR s.ticker ILIKE $2) \
         ORDER BY s.started_at DESC LIMIT $3",
    )
    .bind(status)
    .bind(like(&q.q))
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        json!({"items": rows.iter().map(|r| r.get::<Value, _>("row")).collect::<Vec<_>>()}),
    ))
}

pub async fn settlement_detail(
    State(state): State<AppState>,
    _operator: Operator,
    Path(ticker): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let s =
        sqlx::query("SELECT to_jsonb(s.*) AS row FROM settlement.settlements s WHERE ticker = $1")
            .bind(&ticker)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "no settlement for this contract",
                )
            })?;
    let payouts = sqlx::query(
        "SELECT user_id, position_qty, payout_micro_usdc, status, posted_at FROM settlement.settlement_payouts \
         WHERE ticker = $1 ORDER BY payout_micro_usdc DESC, id LIMIT 300",
    )
    .bind(&ticker)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({
        "settlement": s.get::<Value, _>("row"),
        "payouts": payouts.iter().map(|r| json!({
            "user_id": r.get::<String, _>("user_id"),
            "position_qty": r.get::<i64, _>("position_qty"),
            "payout_micro_usdc": r.get::<i64, _>("payout_micro_usdc"),
            "status": r.get::<String, _>("status"),
            "posted_at": crate::users::ts(r.get("posted_at")),
        })).collect::<Vec<_>>(),
    })))
}

pub async fn event_settlements(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = check_status(&q.status)?;
    let rows = sqlx::query(
        "SELECT to_jsonb(s.*) AS row FROM settlement.event_settlements s \
         WHERE ($1::text IS NULL OR s.status = $1) AND ($2::text IS NULL OR s.event_ticker ILIKE $2) \
         ORDER BY s.started_at DESC LIMIT $3",
    )
    .bind(status)
    .bind(like(&q.q))
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        json!({"items": rows.iter().map(|r| r.get::<Value, _>("row")).collect::<Vec<_>>()}),
    ))
}

pub async fn event_settlement_detail(
    State(state): State<AppState>,
    _operator: Operator,
    Path(event_ticker): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let s = sqlx::query(
        "SELECT to_jsonb(s.*) AS row FROM settlement.event_settlements s WHERE event_ticker = $1",
    )
    .bind(&event_ticker)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "no settlement for this event",
        )
    })?;
    let lines = sqlx::query(
        "SELECT user_id, net_micro_usdc, margin_released_micro_usdc, status, posted_at \
         FROM settlement.event_settlement_lines WHERE event_ticker = $1 ORDER BY abs(net_micro_usdc) DESC, id LIMIT 300",
    )
    .bind(&event_ticker)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({
        "settlement": s.get::<Value, _>("row"),
        "lines": lines.iter().map(|r| json!({
            "user_id": r.get::<String, _>("user_id"),
            "net_micro_usdc": r.get::<i64, _>("net_micro_usdc"),
            "margin_released_micro_usdc": r.get::<i64, _>("margin_released_micro_usdc"),
            "status": r.get::<String, _>("status"),
            "posted_at": crate::users::ts(r.get("posted_at")),
        })).collect::<Vec<_>>(),
    })))
}

pub async fn resolutions(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT to_jsonb(r.*) AS row FROM oracle.resolutions r \
         WHERE ($1::text IS NULL OR r.event_ticker ILIKE $1) ORDER BY r.updated_at DESC LIMIT $2",
    )
    .bind(like(&q.q))
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        json!({"items": rows.iter().map(|r| r.get::<Value, _>("row")).collect::<Vec<_>>()}),
    ))
}
