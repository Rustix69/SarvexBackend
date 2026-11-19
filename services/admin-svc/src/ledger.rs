//! Read-only ledger browser (plan step 19): accounts, entries, transactions, holds.
//! Every transaction view carries its debit and credit totals, which must match.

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
pub struct AccountsQuery {
    q: Option<String>,
    r#type: Option<String>,
    limit: Option<i64>,
}

pub async fn accounts(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<AccountsQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(t) = q.r#type.as_deref().filter(|t| !t.is_empty()) {
        if !matches!(t, "ASSET" | "LIABILITY" | "EQUITY" | "REVENUE" | "EXPENSE") {
            return Err(ApiError::invalid("unknown account type"));
        }
    }
    let pattern =
        q.q.as_deref()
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
    // House accounts (no user) come first, so revenue, escrow and clearing are always on top.
    let rows = sqlx::query(
        "WITH page AS ( \
           SELECT a.account_id, a.account_code, a.account_type::text AS account_type, a.user_id \
           FROM ledger.accounts a \
           WHERE ($1::text IS NULL OR a.account_code ILIKE $1 OR a.user_id ILIKE $1) \
             AND ($2::text IS NULL OR a.account_type::text = $2) \
           ORDER BY (a.user_id IS NULL) DESC, a.account_code LIMIT $3 \
         ) SELECT p.*, e.running_balance_micro_usdc AS balance, e.posted_at AS last_entry_at \
           FROM page p LEFT JOIN LATERAL ( \
             SELECT running_balance_micro_usdc, posted_at FROM ledger.entries e \
             WHERE e.account_id = p.account_id ORDER BY e.entry_id DESC LIMIT 1 \
           ) e ON TRUE \
           ORDER BY (p.user_id IS NULL) DESC, p.account_code",
    )
    .bind(pattern.as_deref())
    .bind(q.r#type.as_deref().filter(|t| !t.is_empty()))
    .bind(q.limit.unwrap_or(100).clamp(1, 300))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "account_id": r.get::<i64, _>("account_id"),
        "account_code": r.get::<String, _>("account_code"),
        "account_type": r.get::<String, _>("account_type"),
        "user_id": r.get::<Option<String>, _>("user_id"),
        "balance_micro_usdc": r.get::<Option<i64>, _>("balance"),
        "last_entry_at": ts(r.get("last_entry_at")),
    })).collect::<Vec<_>>()})))
}

#[derive(Debug, Default, Deserialize)]
pub struct EntriesQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn account_entries(
    State(state): State<AppState>,
    _operator: Operator,
    Path(account_id): Path<i64>,
    Query(q): Query<EntriesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT entry_id, tx_id, direction, amount_micro_usdc, running_balance_micro_usdc, memo, posted_at \
         FROM ledger.entries WHERE account_id = $1 AND ($2::bigint IS NULL OR entry_id < $2) \
         ORDER BY entry_id DESC LIMIT $3",
    )
    .bind(account_id)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "entry_id": r.get::<i64, _>("entry_id"),
                "tx_id": r.get::<i64, _>("tx_id"),
                "direction": r.get::<String, _>("direction").trim().to_string(),
                "amount_micro_usdc": r.get::<i64, _>("amount_micro_usdc"),
                "balance_micro_usdc": r.get::<i64, _>("running_balance_micro_usdc"),
                "memo": r.get::<Option<String>, _>("memo"),
                "posted_at": ts(r.get("posted_at")),
            })
        })
        .collect();
    let next = if items.len() as i64 == limit {
        items.last().and_then(|l| l["entry_id"].as_i64())
    } else {
        None
    };
    Ok(Json(json!({"items": items, "next_before": next})))
}

#[derive(Debug, Default, Deserialize)]
pub struct TxQuery {
    reason_code: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn transactions(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<TxQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT tx_id, reason_code, posted_at FROM ledger.transactions \
         WHERE ($1::text IS NULL OR reason_code = $1) \
           AND ($2::timestamptz IS NULL OR posted_at >= $2) AND ($3::timestamptz IS NULL OR posted_at <= $3) \
           AND ($4::bigint IS NULL OR tx_id < $4) \
         ORDER BY tx_id DESC LIMIT $5",
    )
    .bind(q.reason_code.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(q.from)
    .bind(q.to)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "tx_id": r.get::<i64, _>("tx_id"),
                "reason_code": r.get::<String, _>("reason_code"),
                "posted_at": ts(r.get("posted_at")),
            })
        })
        .collect();
    let next = if items.len() as i64 == limit {
        items.last().and_then(|l| l["tx_id"].as_i64())
    } else {
        None
    };
    Ok(Json(json!({"items": items, "next_before": next})))
}

pub async fn transaction_detail(
    State(state): State<AppState>,
    _operator: Operator,
    Path(tx_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let tx = sqlx::query(
        "SELECT tx_id, idempotency_key, reason_code, metadata, posted_at FROM ledger.transactions WHERE tx_id = $1",
    )
    .bind(tx_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such transaction"))?;
    let entries = sqlx::query(
        "SELECT e.entry_id, a.account_code, e.direction, e.amount_micro_usdc, e.memo \
         FROM ledger.entries e JOIN ledger.accounts a ON a.account_id = e.account_id \
         WHERE e.tx_id = $1 ORDER BY e.entry_id",
    )
    .bind(tx_id)
    .fetch_all(&state.pool)
    .await?;
    let sum = |dir: &str| -> i64 {
        entries
            .iter()
            .filter(|r| r.get::<String, _>("direction").trim() == dir)
            .map(|r| r.get::<i64, _>("amount_micro_usdc"))
            .sum()
    };
    let (debits, credits) = (sum("DR"), sum("CR"));
    Ok(Json(json!({
        "tx_id": tx.get::<i64, _>("tx_id"),
        "idempotency_key": tx.get::<String, _>("idempotency_key"),
        "reason_code": tx.get::<String, _>("reason_code"),
        "metadata": tx.get::<Value, _>("metadata"),
        "posted_at": ts(tx.get("posted_at")),
        "total_debits_micro_usdc": debits,
        "total_credits_micro_usdc": credits,
        "balanced": debits == credits,
        "entries": entries.iter().map(|r| json!({
            "entry_id": r.get::<i64, _>("entry_id"),
            "account_code": r.get::<String, _>("account_code"),
            "direction": r.get::<String, _>("direction").trim().to_string(),
            "amount_micro_usdc": r.get::<i64, _>("amount_micro_usdc"),
            "memo": r.get::<Option<String>, _>("memo"),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct HoldsQuery {
    status: Option<String>,
    user_id: Option<String>,
    limit: Option<i64>,
}

pub async fn holds(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<HoldsQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(s) = q.status.as_deref().filter(|s| !s.is_empty()) {
        if !matches!(s, "ACTIVE" | "CLOSED") {
            return Err(ApiError::invalid("status must be ACTIVE or CLOSED"));
        }
    }
    let rows = sqlx::query(
        "SELECT to_jsonb(h.*) AS row FROM ledger.holds h \
         WHERE ($1::text IS NULL OR h.status = $1) AND ($2::text IS NULL OR h.user_id = $2) \
         ORDER BY h.created_at DESC LIMIT $3",
    )
    .bind(q.status.as_deref().filter(|s| !s.is_empty()))
    .bind(
        q.user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .bind(q.limit.unwrap_or(100).clamp(1, 300))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        json!({"items": rows.iter().map(|r| r.get::<Value, _>("row")).collect::<Vec<_>>()}),
    ))
}
