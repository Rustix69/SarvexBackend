//! `GET /admin/v1/overview`: the dashboard's numbers in one read-only call.
//!
//! Users whose id starts with `u_bot_` (market-making bots) or `u_apitest_` (smoke-test accounts)
//! are "internal": left out of the figures unless `include_internal=true`, so the dashboard shows
//! real customers by default.

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;

#[derive(Debug, Default, Deserialize)]
pub struct OverviewQuery {
    #[serde(default)]
    include_internal: bool,
}

/// Notional of a fill in micro-USDC, as `fees::trade_notional_micro` computes it: binary fills use
/// 10_000 micro-USDC per tick, futures use the contract's tick value.
const NOTIONAL: &str =
    "(CASE WHEN c.kind = 'BINARY' THEN f.price_ticks * f.count * 10000 ELSE f.price_ticks * f.count * c.tick_value_micro END)";

/// SQL fragment: user id is not an internal account.
const NOT_INTERNAL: &str =
    "(u.user_id NOT LIKE 'u\\_bot\\_%' AND u.user_id NOT LIKE 'u\\_apitest\\_%')";

pub async fn overview(
    State(state): State<AppState>,
    _operator: Operator,
    Query(query): Query<OverviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let pool = &state.pool;
    let internal = query.include_internal;

    // Exchange mode.
    let exchange = sqlx::query(
        "SELECT effective_mode, in_maintenance, message FROM orders.exchange_status_now",
    )
    .fetch_optional(pool)
    .await?
    .map(|r| {
        json!({
            "mode": r.get::<String, _>("effective_mode"),
            "in_maintenance": r.get::<bool, _>("in_maintenance"),
            "message": r.get::<Option<String>, _>("message"),
        })
    })
    .unwrap_or(Value::Null);

    // Users.
    let users_sql = format!(
        "SELECT count(*) AS total, \
                count(*) FILTER (WHERE u.created_at > now() - interval '24 hours') AS new_24h, \
                count(*) FILTER (WHERE u.created_at > now() - interval '7 days') AS new_7d \
         FROM auth.users u WHERE u.status = 'ACTIVE' AND ($1 OR {NOT_INTERNAL})"
    );
    let u = sqlx::query(&users_sql)
        .bind(internal)
        .fetch_one(pool)
        .await?;

    // Trading activity over 24 hours and 7 days.
    // A fill counts when at least one side is a non-internal user (a bot trading with a customer is
    // real volume); active traders are the distinct non-internal parties.
    let activity_sql = |window: &str| {
        let not_internal = |col: &str| {
            format!("({col} NOT LIKE 'u\\_bot\\_%' AND {col} NOT LIKE 'u\\_apitest\\_%')")
        };
        let (maker_ok, taker_ok) = (
            not_internal("f.maker_user_id"),
            not_internal("f.taker_user_id"),
        );
        format!(
            "SELECT count(*) AS fills, COALESCE(sum({NOTIONAL}), 0)::bigint AS volume, \
                    COALESCE(sum(f.maker_fee_micro_usdc + f.taker_fee_micro_usdc), 0)::bigint AS fees, \
                    (SELECT count(DISTINCT p) FROM unnest(array_agg(f.maker_user_id) || array_agg(f.taker_user_id)) AS p \
                      WHERE $1 OR (p NOT LIKE 'u\\_bot\\_%' AND p NOT LIKE 'u\\_apitest\\_%')) AS traders \
             FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
             WHERE f.created_at > now() - interval '{window}' AND ($1 OR {maker_ok} OR {taker_ok})"
        )
    };
    let day = sqlx::query(&activity_sql("24 hours"))
        .bind(internal)
        .fetch_one(pool)
        .await?;
    let week = sqlx::query(&activity_sql("7 days"))
        .bind(internal)
        .fetch_one(pool)
        .await?;
    let activity = |r: &sqlx::postgres::PgRow| {
        json!({
            "fills": r.get::<i64, _>("fills"),
            "volume_micro_usdc": r.get::<i64, _>("volume"),
            "fees_micro_usdc": r.get::<i64, _>("fees"),
            "active_traders": r.get::<i64, _>("traders"),
        })
    };

    // Resting orders now.
    let open_orders: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(n), 0)::bigint FROM (SELECT t.ticker, \
           (SELECT count(*) FROM orders.orders o WHERE o.ticker = t.ticker AND o.status IN ('OPEN', 'PARTIAL')) AS n \
         FROM refdata.contracts t WHERE t.state IN ('OPEN', 'HALTED')) x",
    )
    .fetch_one(pool)
    .await?;

    // Contracts by state and kind.
    let mut contracts_by_state = Map::new();
    for r in
        sqlx::query("SELECT state::text AS state, count(*) AS n FROM refdata.contracts GROUP BY 1")
            .fetch_all(pool)
            .await?
    {
        contracts_by_state.insert(r.get::<String, _>("state"), json!(r.get::<i64, _>("n")));
    }
    let mut contracts_by_kind = Map::new();
    for r in sqlx::query("SELECT kind::text AS kind, count(*) AS n FROM refdata.contracts WHERE state IN ('OPEN', 'HALTED') GROUP BY 1")
        .fetch_all(pool)
        .await?
    {
        contracts_by_kind.insert(r.get::<String, _>("kind"), json!(r.get::<i64, _>("n")));
    }

    // Funds held on the exchange.
    let funds_sql = format!(
        "SELECT COALESCE(sum(b.cash_micro_usdc), 0)::bigint AS cash, COALESCE(sum(b.held_micro_usdc), 0)::bigint AS held, count(*) AS accounts \
         FROM ledger.user_balances b JOIN auth.users u ON u.user_id = b.user_id WHERE $1 OR {NOT_INTERNAL}"
    );
    let funds = sqlx::query(&funds_sql)
        .bind(internal)
        .fetch_one(pool)
        .await?;

    // Things that need a person to look at them.
    let mut attention: Vec<Value> = Vec::new();
    let mut flag = |code: &str, severity: &str, count: i64, text: &str| {
        if count > 0 {
            attention
                .push(json!({"code": code, "severity": severity, "count": count, "message": text, "link": link_for(code)}));
        }
    };
    let count =
        |sql: &'static str| async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(pool).await };
    flag(
        "OPEN_PAST_CLOSE",
        "warning",
        count("SELECT count(*) FROM refdata.contracts WHERE state = 'OPEN' AND close_at IS NOT NULL AND close_at < now() - interval '5 minutes'").await?,
        "Contracts still open after their close time",
    );
    flag(
        "SETTLEMENT_FAILED_OR_STUCK",
        "critical",
        count("SELECT (SELECT count(*) FROM settlement.settlements WHERE status = 'FAILED' OR (status = 'POSTING' AND started_at < now() - interval '15 minutes')) \
                    + (SELECT count(*) FROM settlement.event_settlements WHERE status = 'FAILED' OR (status = 'POSTING' AND started_at < now() - interval '15 minutes'))").await?,
        "Settlements that failed or have been posting for over 15 minutes",
    );
    flag(
        "AWAITING_RESOLUTION",
        "warning",
        count("SELECT count(*) FROM refdata.contracts c WHERE c.state IN ('CLOSED', 'RESOLVING') \
                 AND NOT EXISTS (SELECT 1 FROM oracle.resolutions r WHERE r.event_ticker = c.event_ticker AND r.status::text = 'FINALIZED')").await?,
        "Closed contracts whose event has no finalised result",
    );
    flag(
        "CLOSED_NOT_SETTLED",
        "info",
        count("SELECT count(*) FROM refdata.contracts WHERE state IN ('CLOSED', 'RESOLVING')")
            .await?,
        "Closed contracts waiting to be settled",
    );
    flag(
        "MISSING_CLOSE_SEQ",
        "critical",
        count("SELECT count(*) FROM refdata.contracts WHERE state IN ('CLOSED', 'RESOLVING', 'SETTLED') AND close_global_seq IS NULL").await?,
        "Closed contracts with no recorded close point (settlement cannot cut off fills)",
    );
    flag(
        "POSTING_BACKLOG",
        "critical",
        count("SELECT count(*) FROM orders.fill_posting_outbox WHERE status <> 'POSTED' AND created_at < now() - interval '2 minutes'").await?,
        "Fills not yet posted to the ledger for over 2 minutes",
    );
    flag(
        "PENDING_MARKET_REQUESTS",
        "info",
        count("SELECT count(*) FROM refdata.market_requests WHERE status IN ('REQUESTED', 'UNDER_REVIEW')").await?,
        "Market requests waiting for review",
    );
    flag(
        "STUCK_TRIGGERS",
        "warning",
        count("SELECT count(*) FROM orders.trigger_orders WHERE status = 'FIRING' AND updated_at < now() - interval '2 minutes'").await?,
        "Trigger orders stuck while firing",
    );
    flag(
        "OVERDUE_CANCEL_AFTER",
        "warning",
        count("SELECT count(*) FROM orders.cancel_after WHERE source = 'timer' AND now() > fire_at + interval '2 minutes'").await?,
        "Cancel-after timers that should have fired",
    );

    let suspended: i64 =
        sqlx::query_scalar("SELECT count(*) FROM auth.users WHERE status <> 'ACTIVE'")
            .fetch_one(pool)
            .await?;
    let visitors: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT user_id) FROM admin.user_usage_daily WHERE usage_date >= current_date - 1 \
           AND ($1 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%'))",
    )
    .bind(internal)
    .fetch_one(pool)
    .await?;

    Ok(Json(json!({
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "include_internal": internal,
        "exchange": exchange,
        "users": {
            "total": u.get::<i64, _>("total"),
            "new_24h": u.get::<i64, _>("new_24h"),
            "new_7d": u.get::<i64, _>("new_7d"),
            "suspended": suspended,
            "active_visitors_48h": visitors,
        },
        "activity_24h": activity(&day),
        "activity_7d": activity(&week),
        "open_orders": open_orders,
        "contracts": {"by_state": contracts_by_state, "open_by_kind": contracts_by_kind},
        "funds": {
            "cash_micro_usdc": funds.get::<i64, _>("cash"),
            "held_micro_usdc": funds.get::<i64, _>("held"),
            "accounts": funds.get::<i64, _>("accounts"),
        },
        "attention": attention,
    })))
}

/// Which admin screen explains each attention item.
fn link_for(code: &str) -> &'static str {
    match code {
        "OPEN_PAST_CLOSE" | "CLOSED_NOT_SETTLED" | "MISSING_CLOSE_SEQ" | "AWAITING_RESOLUTION" => {
            "contracts"
        }
        "SETTLEMENT_FAILED_OR_STUCK" => "settlements",
        "POSTING_BACKLOG" | "OVERDUE_CANCEL_AFTER" => "health",
        "STUCK_TRIGGERS" => "orders",
        _ => "overview",
    }
}
