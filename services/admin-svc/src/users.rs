//! Read-only user directory and profile (plan step 16).
//!
//! `GET /admin/v1/users` lists registered users and, with `type=all|bots`, ledger-only accounts
//! (market-making bots, demo ids). `GET /admin/v1/users/{user_id}` returns one profile with
//! balances, positions, recent orders and fills, API keys (never the hash), usage and logins.

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

#[derive(Debug, Default, Deserialize)]
pub struct UsersQuery {
    q: Option<String>,
    status: Option<String>,
    /// `registered` (default), `bots` or `all`.
    r#type: Option<String>,
    /// `created_at` (default), `cash`, `last_active` or `user_id`.
    sort: Option<String>,
    /// `asc` or `desc` (default).
    dir: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

pub fn ts(v: Option<DateTime<Utc>>) -> Value {
    v.map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null)
}

pub async fn list(
    State(state): State<AppState>,
    _operator: Operator,
    Query(query): Query<UsersQuery>,
) -> Result<Json<Value>, ApiError> {
    let kind = query.r#type.as_deref().unwrap_or("registered");
    if !matches!(kind, "registered" | "bots" | "all") {
        return Err(ApiError::invalid("type must be registered, bots or all"));
    }
    if let Some(s) = query.status.as_deref() {
        if !matches!(s, "ACTIVE" | "SUSPENDED" | "CLOSED") {
            return Err(ApiError::invalid(
                "status must be ACTIVE, SUSPENDED or CLOSED",
            ));
        }
    }
    // Column names come from this fixed list, never from the request.
    let sort_col = match query.sort.as_deref().unwrap_or("created_at") {
        "created_at" => "created_at",
        "cash" => "cash_micro",
        "last_active" => "last_active_at",
        "user_id" => "user_id",
        _ => {
            return Err(ApiError::invalid(
                "sort must be created_at, cash, last_active or user_id",
            ))
        }
    };
    let dir = if query.dir.as_deref() == Some("asc") {
        "ASC"
    } else {
        "DESC"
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

    // Every user id we know about: registered users plus any id that only has ledger accounts.
    let sql = format!(
        "WITH base AS ( \
           SELECT u.user_id, u.email, u.status, u.created_at, u.last_country AS country, \
                  u.last_ip::text AS last_ip, u.last_login_at, TRUE AS registered \
           FROM auth.users u \
           UNION ALL \
           SELECT a.user_id, NULL, NULL, min(a.created_at), NULL, NULL, NULL, FALSE \
           FROM ledger.accounts a WHERE a.user_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM auth.users u WHERE u.user_id = a.user_id) \
           GROUP BY a.user_id \
         ), filt AS ( \
           SELECT b.*, COALESCE(bal.cash_micro_usdc, 0) AS cash_micro, COALESCE(bal.held_micro_usdc, 0) AS held_micro, \
                  (SELECT max(last_seen_at) FROM admin.user_usage_daily d WHERE d.user_id = b.user_id) AS last_active_at \
           FROM base b LEFT JOIN ledger.user_balances bal ON bal.user_id = b.user_id \
           WHERE ($1::text IS NULL OR b.user_id ILIKE $1 OR b.email ILIKE $1) \
             AND ($2::text IS NULL OR b.status = $2) \
             AND (CASE $3 WHEN 'registered' THEN b.registered \
                          WHEN 'bots' THEN b.user_id LIKE 'u\\_bot\\_%' \
                          ELSE TRUE END) \
         ) \
         SELECT f.*, count(*) OVER () AS total, \
                (SELECT count(*) FROM orders.orders o WHERE o.user_id = f.user_id AND o.status IN ('OPEN','PARTIAL')) AS open_orders, \
                (SELECT count(*) FROM position.positions p WHERE p.user_id = f.user_id AND p.net_qty <> 0) AS positions_open, \
                (SELECT count(*) FROM auth.api_keys k JOIN auth.users uu ON uu.subject_id = k.subject_id \
                  WHERE uu.user_id = f.user_id AND k.revoked_at IS NULL) AS api_keys_active \
         FROM filt f ORDER BY {sort_col} {dir} NULLS LAST, user_id LIMIT $4 OFFSET $5"
    );
    let rows = sqlx::query(&sql)
        .bind(pattern.as_deref())
        .bind(query.status.as_deref())
        .bind(kind)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?;
    let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "user_id": r.get::<String, _>("user_id"),
                "email": r.get::<Option<String>, _>("email"),
                "status": r.get::<Option<String>, _>("status"),
                "registered": r.get::<bool, _>("registered"),
                "created_at": ts(r.get("created_at")),
                "country": r.get::<Option<String>, _>("country"),
                "last_ip": r.get::<Option<String>, _>("last_ip"),
                "last_login_at": ts(r.get("last_login_at")),
                "last_active_at": ts(r.get("last_active_at")),
                "cash_micro_usdc": r.get::<i64, _>("cash_micro"),
                "held_micro_usdc": r.get::<i64, _>("held_micro"),
                "open_orders": r.get::<i64, _>("open_orders"),
                "positions_open": r.get::<i64, _>("positions_open"),
                "api_keys_active": r.get::<i64, _>("api_keys_active"),
            })
        })
        .collect();
    Ok(Json(
        json!({"items": items, "total": total, "limit": limit, "offset": offset}),
    ))
}

pub async fn profile(
    State(state): State<AppState>,
    _operator: Operator,
    Path(user_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let pool = &state.pool;
    let account = sqlx::query(
        "SELECT subject_id::text AS subject_id, email, status, created_at, signup_ip::text AS signup_ip, \
                signup_country, last_ip::text AS last_ip, last_country, last_login_at \
         FROM auth.users WHERE user_id = $1",
    )
    .bind(&user_id)
    .fetch_optional(pool)
    .await?;
    let balance = sqlx::query(
        "SELECT cash_micro_usdc, held_micro_usdc FROM ledger.user_balances WHERE user_id = $1",
    )
    .bind(&user_id)
    .fetch_optional(pool)
    .await?;
    if account.is_none() && balance.is_none() {
        return Err(ApiError::new(
            axum::http::StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "no such user",
        ));
    }

    let totals = sqlx::query(
        "SELECT count(*) AS fills, \
                COALESCE(sum(CASE WHEN c.kind = 'BINARY' THEN f.price_ticks * f.count * 10000 \
                                  ELSE f.price_ticks * f.count * c.tick_value_micro END), 0)::bigint AS volume, \
                COALESCE(sum(CASE WHEN f.maker_user_id = $1 THEN f.maker_fee_micro_usdc ELSE f.taker_fee_micro_usdc END), 0)::bigint AS fees, \
                count(*) FILTER (WHERE f.created_at > now() - interval '30 days') AS fills_30d \
         FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
         WHERE f.maker_user_id = $1 OR f.taker_user_id = $1",
    )
    .bind(&user_id)
    .fetch_one(pool)
    .await?;

    let positions = sqlx::query(
        "SELECT ticker, net_qty, updated_at FROM position.positions \
         WHERE user_id = $1 AND net_qty <> 0 ORDER BY abs(net_qty) DESC LIMIT 100",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let orders = sqlx::query(
        "SELECT order_id, ticker, side, action, price_ticks, count, filled_count, status, reject_code, created_at \
         FROM orders.orders WHERE user_id = $1 ORDER BY created_at DESC, order_id DESC LIMIT 50",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let fills = sqlx::query(
        "SELECT fill_id, ticker, price_ticks, count, (maker_user_id = $1) AS was_maker, \
                CASE WHEN maker_user_id = $1 THEN maker_fee_micro_usdc ELSE taker_fee_micro_usdc END AS fee, created_at \
         FROM orders.fills WHERE maker_user_id = $1 OR taker_user_id = $1 \
         ORDER BY global_seq DESC LIMIT 50",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let keys = sqlx::query(
        "SELECT k.key_prefix, k.name, k.scopes, k.created_at, k.expires_at, k.last_used_at, k.revoked_at \
         FROM auth.api_keys k JOIN auth.users u ON u.subject_id = k.subject_id \
         WHERE u.user_id = $1 ORDER BY k.created_at DESC",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let usage = sqlx::query(
        "SELECT usage_date::text AS day, auth_method, request_count FROM admin.user_usage_daily \
         WHERE user_id = $1 AND usage_date > current_date - 14 ORDER BY usage_date DESC, auth_method",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let errors = sqlx::query(
        "SELECT code, sum(count)::bigint AS n FROM admin.api_errors_daily \
         WHERE subject = $1 AND usage_date > current_date - 14 GROUP BY code ORDER BY n DESC LIMIT 20",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;
    let events = sqlx::query(
        "SELECT event_type, remote_addr::text AS ip, user_agent, created_at FROM auth.audit_events \
         WHERE user_id = $1 ORDER BY audit_id DESC LIMIT 30",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await?;

    let acct = account.as_ref().map(|r| {
        json!({
            "email": r.get::<String, _>("email"),
            "status": r.get::<String, _>("status"),
            "created_at": ts(r.get("created_at")),
            "signup_ip": r.get::<Option<String>, _>("signup_ip"),
            "signup_country": r.get::<Option<String>, _>("signup_country"),
            "last_ip": r.get::<Option<String>, _>("last_ip"),
            "last_country": r.get::<Option<String>, _>("last_country"),
            "last_login_at": ts(r.get("last_login_at")),
        })
    });
    Ok(Json(json!({
        "user_id": user_id,
        "account": acct,
        "balance": balance.map(|b| json!({
            "cash_micro_usdc": b.get::<i64, _>("cash_micro_usdc"),
            "held_micro_usdc": b.get::<i64, _>("held_micro_usdc"),
        })),
        "totals": {
            "fills": totals.get::<i64, _>("fills"),
            "fills_30d": totals.get::<i64, _>("fills_30d"),
            "volume_micro_usdc": totals.get::<i64, _>("volume"),
            "fees_micro_usdc": totals.get::<i64, _>("fees"),
        },
        "positions": positions.iter().map(|r| json!({
            "ticker": r.get::<String, _>("ticker"),
            "net_qty": r.get::<i64, _>("net_qty"),
            "updated_at": ts(r.get("updated_at")),
        })).collect::<Vec<_>>(),
        "orders": orders.iter().map(|r| json!({
            "order_id": r.get::<String, _>("order_id"),
            "ticker": r.get::<String, _>("ticker"),
            "side": r.get::<i32, _>("side"),
            "action": r.get::<i32, _>("action"),
            "price_ticks": r.get::<i64, _>("price_ticks"),
            "count": r.get::<i64, _>("count"),
            "filled_count": r.get::<i64, _>("filled_count"),
            "status": r.get::<String, _>("status"),
            "reject_code": r.get::<Option<String>, _>("reject_code"),
            "created_at": ts(r.get("created_at")),
        })).collect::<Vec<_>>(),
        "fills": fills.iter().map(|r| json!({
            "fill_id": r.get::<String, _>("fill_id"),
            "ticker": r.get::<String, _>("ticker"),
            "price_ticks": r.get::<i64, _>("price_ticks"),
            "count": r.get::<i64, _>("count"),
            "was_maker": r.get::<bool, _>("was_maker"),
            "fee_micro_usdc": r.get::<i64, _>("fee"),
            "created_at": ts(r.get("created_at")),
        })).collect::<Vec<_>>(),
        "api_keys": keys.iter().map(|r| json!({
            "key_prefix": r.get::<String, _>("key_prefix"),
            "name": r.get::<String, _>("name"),
            "scopes": r.get::<Vec<String>, _>("scopes"),
            "created_at": ts(r.get("created_at")),
            "expires_at": ts(r.get("expires_at")),
            "last_used_at": ts(r.get("last_used_at")),
            "revoked_at": ts(r.get("revoked_at")),
        })).collect::<Vec<_>>(),
        "usage": usage.iter().map(|r| json!({
            "day": r.get::<String, _>("day"),
            "auth_method": r.get::<String, _>("auth_method"),
            "requests": r.get::<i64, _>("request_count"),
        })).collect::<Vec<_>>(),
        "errors": errors.iter().map(|r| json!({
            "code": r.get::<String, _>("code"),
            "count": r.get::<i64, _>("n"),
        })).collect::<Vec<_>>(),
        "events": events.iter().map(|r| json!({
            "event_type": r.get::<String, _>("event_type"),
            "ip": r.get::<Option<String>, _>("ip"),
            "user_agent": r.get::<Option<String>, _>("user_agent"),
            "created_at": ts(r.get("created_at")),
        })).collect::<Vec<_>>(),
    })))
}
