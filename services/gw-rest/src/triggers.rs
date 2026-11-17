//! Trigger orders for futures: STOP_MARKET, STOP_LIMIT, TAKE_PROFIT, TAKE_PROFIT_LIMIT.
//! See `docs/api-expansion/TRIGGER_ORDERS_DESIGN.md`.
//!
//! A trigger is placed with `POST /v1/orders` and stored in `orders.trigger_orders`. It reserves
//! nothing and never touches the book. The engine below watches each ticker's last trade price
//! and, when a trigger is crossed, submits an ordinary order through [`execute_order`], so a fired
//! trigger obeys exactly the rules a hand-placed order does (exchange mode, per-key caps, market
//! protection price, side normalisation, idempotency).

use super::{error_response, execute_order, expansion, AppState, KeyContext, OrderInput};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;

pub(crate) const TRIGGER_TYPES: [&str; 4] = [
    "STOP_MARKET",
    "STOP_LIMIT",
    "TAKE_PROFIT",
    "TAKE_PROFIT_LIMIT",
];
pub(crate) const TRIGGER_ID_PREFIX: &str = "trg_";

/// Per-user caps so one account cannot flood the engine.
const MAX_PENDING_PER_USER: i64 = 50;
const MAX_PENDING_PER_TICKER: i64 = 20;
/// How long a fired trigger keeps retrying a transient refusal before it is rejected.
const RETRY_WINDOW_SECS: i64 = 60;
/// A claimed trigger whose gateway died is picked up again after this lease.
const LEASE_SECS: i64 = 20;
const RETRY_DELAY_SECS: i64 = 2;
const TICK: Duration = Duration::from_millis(500);
/// One hour of ticks.
const PRUNE_EVERY_TICKS: u64 = 7_200;

// ---------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------

pub(crate) fn is_trigger_type(order_type: &str) -> bool {
    TRIGGER_TYPES.contains(&order_type)
}

fn is_stop(order_type: &str) -> bool {
    order_type.starts_with("STOP")
}

/// Market-style triggers submit a market (IOC) order when they fire; the others a limit order.
fn is_market_style(order_type: &str) -> bool {
    matches!(order_type, "STOP_MARKET" | "TAKE_PROFIT")
}

/// Futures share one LONG book: SHORT is LONG with the action flipped. An order "sells on the
/// book" when it reduces a long position: SELL on LONG, or BUY on SHORT.
pub(crate) fn sells_on_book(side: &str, action: &str) -> bool {
    matches!((side, action), ("LONG", "SELL") | ("SHORT", "BUY"))
}

/// `LTE`: fires when the last trade price is at or below the trigger. `GTE`: at or above.
pub(crate) fn trigger_direction(order_type: &str, side: &str, action: &str) -> &'static str {
    match (is_stop(order_type), sells_on_book(side, action)) {
        // A stop on a long sells into falling prices; a stop on a short buys into rising ones.
        (true, true) | (false, false) => "LTE",
        // A take-profit on a long sells into rising prices; on a short buys into falling ones.
        (true, false) | (false, true) => "GTE",
    }
}

pub(crate) fn crosses(direction: &str, last_price_ticks: i64, trigger_price_ticks: i64) -> bool {
    match direction {
        "LTE" => last_price_ticks <= trigger_price_ticks,
        "GTE" => last_price_ticks >= trigger_price_ticks,
        _ => false,
    }
}

/// What to do with a fired trigger whose order was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The exchange is not accepting orders (`EXCHANGE_CANCEL_ONLY`, `EXCHANGE_CLOSED`). The
    /// trigger has already been crossed, so it goes back to PENDING, marked as held, and fires as
    /// soon as trading resumes, however long the halt lasts.
    HoldForExchange,
    /// A refusal that may clear up within seconds (empty book for a market order, a service
    /// restarting): retried for `RETRY_WINDOW_SECS`, then rejected.
    RetryBriefly,
    /// Nothing will change by trying again: rejected now.
    Final,
}

/// The ledger's refusal surfaces as HTTP 502 `INTERNAL` with "insufficient funds" in the message
/// (decided 12 Nov 2026 not to change the status). It is permanent for this order.
pub(crate) fn is_insufficient_funds(code: &str, http_status: Option<u16>, message: &str) -> bool {
    code == "INSUFFICIENT_FUNDS"
        || (matches!(http_status, Some(502)) && message.to_ascii_lowercase().contains("insufficient funds"))
}

pub(crate) fn classify_refusal(code: &str, http_status: Option<u16>, message: &str) -> Refusal {
    if code.starts_with("EXCHANGE_") {
        Refusal::HoldForExchange
    } else if is_insufficient_funds(code, http_status, message) {
        Refusal::Final
    } else if code == "MARKET_NOT_AVAILABLE" || matches!(http_status, Some(502..=504)) {
        Refusal::RetryBriefly
    } else {
        Refusal::Final
    }
}

/// The code recorded on a rejected trigger: insufficient funds gets its own stable code instead
/// of the gateway's generic `INTERNAL`.
fn reject_code_for(code: &str, http_status: Option<u16>, message: &str) -> String {
    if is_insufficient_funds(code, http_status, message) {
        "INSUFFICIENT_FUNDS".to_owned()
    } else if code.is_empty() {
        "NO_ORDER_RETURNED".to_owned()
    } else {
        code.to_owned()
    }
}

// ---------------------------------------------------------------------------
// Heartbeat: lets operators see that the engine is alive (GET /v1/health/overview, /metrics).
// ---------------------------------------------------------------------------

/// Unix milliseconds of the engine's start and of its last successful pass (0 = never).
static ENGINE_STARTED_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static LAST_TICK_OK_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// A pass runs every 500 ms; five seconds without one means the engine has stopped or is stuck.
pub(crate) const HEARTBEAT_STALE_MS: i64 = 5_000;

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Milliseconds since the last successful pass, or `None` if there has not been one.
pub(crate) fn heartbeat_age_ms() -> Option<i64> {
    match LAST_TICK_OK_MS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        last => Some((now_ms() - last).max(0)),
    }
}

/// `(healthy, message)` for the health overview. A freshly started engine gets one stale
/// period of grace before "never ran" counts as unhealthy.
pub(crate) fn heartbeat_status(started_ms: i64, last_ok_ms: i64, now: i64) -> (bool, String) {
    if started_ms == 0 {
        return (false, "trigger engine has not started".to_owned());
    }
    if last_ok_ms == 0 {
        let up = now - started_ms;
        return (up <= HEARTBEAT_STALE_MS, format!("no successful pass yet ({}s since start)", up / 1000));
    }
    let age = (now - last_ok_ms).max(0);
    (age <= HEARTBEAT_STALE_MS, format!("last successful pass {:.1}s ago", age as f64 / 1000.0))
}

pub(crate) fn heartbeat_now() -> (bool, String) {
    heartbeat_status(
        ENGINE_STARTED_MS.load(std::sync::atomic::Ordering::Relaxed),
        LAST_TICK_OK_MS.load(std::sync::atomic::Ordering::Relaxed),
        now_ms(),
    )
}

fn on_grid(price_ticks: i64, min_ticks: i64, max_ticks: i64, tick_size: i64) -> bool {
    price_ticks >= min_ticks.max(1)
        && price_ticks <= max_ticks
        && tick_size > 0
        && price_ticks % tick_size == 0
}

/// The JSON body an order must have to be submitted when the trigger fires.
fn fire_order_json(
    order_type: &str,
    trigger_id: &str,
    input: &OrderInput,
    reduce_only: bool,
) -> Value {
    let market = is_market_style(order_type);
    json!({
        "client_order_id": format!("trg-{}", trigger_id.trim_start_matches(TRIGGER_ID_PREFIX)),
        "ticker": input.ticker,
        "side": input.side,
        "action": input.action,
        "order_type": if market { "MARKET" } else { "LIMIT" },
        "price_ticks": if market { 0 } else { input.price_ticks },
        "count": input.count,
        "tif": if market { "IOC".to_owned() } else if input.tif.is_empty() { "GTC".to_owned() } else { input.tif.clone() },
        "post_only": !market && input.post_only,
        "reduce_only": reduce_only,
        "stp": input.stp,
        "expires_at": null,
    })
}

/// How a trigger row is shown to clients: the same shape as an order, with trigger fields.
fn trigger_json(row: &sqlx::postgres::PgRow) -> Value {
    let status: String = row.get("status");
    let count: i64 = row.get("count");
    let working = matches!(status.as_str(), "PENDING" | "FIRING");
    let order: Value = row.get("order_json");
    let ts = |name: &str| {
        row.try_get::<Option<DateTime<Utc>>, _>(name)
            .ok()
            .flatten()
            .map(|t| t.to_rfc3339())
    };
    json!({
        "order_id": row.get::<String, _>("trigger_id"),
        "client_order_id": row.get::<String, _>("client_order_id"),
        "user_id": row.get::<String, _>("user_id"),
        "ticker": row.get::<String, _>("ticker"),
        "side": row.get::<String, _>("side"),
        "action": row.get::<String, _>("action"),
        "order_type": row.get::<String, _>("order_type"),
        "trigger_price_ticks": row.get::<i64, _>("trigger_price_ticks"),
        "trigger_direction": row.get::<String, _>("trigger_direction"),
        "price_ticks": row.get::<i64, _>("price_ticks"),
        "count": count,
        "filled_count": 0,
        "remaining_count": if working { count } else { 0 },
        "cancelled_count": if status == "CANCELLED" { count } else { 0 },
        "expired_count": if status == "EXPIRED" { count } else { 0 },
        "tif": order["tif"],
        "post_only": order["post_only"],
        "reduce_only": order["reduce_only"],
        "stp": order["stp"],
        "status": format!("TRIGGER_{status}"),
        // Set while a crossed trigger waits for the exchange to reopen (e.g. EXCHANGE_CANCEL_ONLY).
        "held_reason": row.try_get::<Option<String>, _>("held_reason").ok().flatten(),
        "fired_order_id": row.get::<Option<String>, _>("fired_order_id"),
        "reject_code": row.get::<Option<String>, _>("reject_code").unwrap_or_default(),
        "last_price_ticks": row.get::<Option<i64>, _>("last_price_ticks"),
        "created_at": ts("created_at"),
        "updated_at": ts("updated_at"),
        "fired_at": ts("fired_at"),
        "expires_at": ts("expires_at"),
        "hold_id": "",
        "avg_fill_price_ticks": 0,
    })
}

const SELECT_TRIGGER: &str = "SELECT trigger_id, client_order_id, user_id, ticker, side, action, order_type, trigger_price_ticks, \
     trigger_direction, price_ticks, count, order_json, status, fired_order_id, reject_code, held_reason, last_price_ticks, \
     created_at, updated_at, fired_at, expires_at FROM orders.trigger_orders";

fn db_error(error: sqlx::Error) -> Response {
    tracing::error!(%error, "trigger order database error");
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "trigger order storage failed",
    )
}

async fn last_trade_price(pool: &PgPool, ticker: &str) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT price_ticks FROM orders.fills WHERE ticker = $1 ORDER BY global_seq DESC LIMIT 1",
    )
    .bind(ticker)
    .fetch_optional(pool)
    .await
}

// ---------------------------------------------------------------------------
// Placement
// ---------------------------------------------------------------------------

/// Validates and stores a trigger order. Reached from [`execute_order`] for the four trigger
/// types, so `POST /v1/orders` and `POST /v1/orders/batch` both accept them.
pub(crate) async fn place_trigger(
    state: &AppState,
    user_id: &str,
    key: &KeyContext,
    input: OrderInput,
    order_type: &str,
) -> Result<(Value, StatusCode), Response> {
    use sarvex_contracts::sarvex::v1::{ContractKind, ContractState, GetContractRequest};
    let bad = |message: &str| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", message);

    if input.client_order_id.is_empty() || input.client_order_id.len() > 128 {
        return Err(bad("client_order_id must be 1 to 128 characters"));
    }
    if !matches!(input.side.as_str(), "LONG" | "SHORT" | "YES" | "NO") {
        return Err(bad("side must use an uppercase enum value"));
    }
    if !matches!(input.action.as_str(), "BUY" | "SELL") {
        return Err(bad("action must be BUY or SELL"));
    }
    let contract = match state
        .refdata
        .clone()
        .get_contract(GetContractRequest {
            ticker: input.ticker.clone(),
        })
        .await
    {
        Ok(contract) => contract.into_inner(),
        Err(error) if error.code() == tonic::Code::NotFound => return Err(bad("unknown ticker")),
        Err(error) => return Err(super::grpc_error(error)),
    };
    if ContractKind::try_from(contract.kind).ok() != Some(ContractKind::Scalar) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "TRIGGER_NOT_SUPPORTED",
            "trigger orders are available on futures contracts only",
        ));
    }
    if !matches!(input.side.as_str(), "LONG" | "SHORT") {
        return Err(bad("side must be LONG or SHORT on a futures contract"));
    }
    if ContractState::try_from(contract.state).ok() != Some(ContractState::Open) {
        return Err(bad("the contract is not open for trading"));
    }
    if input.count <= 0 || input.count > contract.max_order_size {
        return Err(bad(
            "count must be positive and within the contract's max order size",
        ));
    }
    let trigger_price = input
        .trigger_price_ticks
        .ok_or_else(|| bad("trigger_price_ticks is required for a trigger order"))?;
    if !on_grid(
        trigger_price,
        contract.min_price_ticks,
        contract.max_price_ticks,
        contract.tick_size,
    ) {
        return Err(bad(
            "trigger_price_ticks must be inside the contract's price band and on its tick grid",
        ));
    }
    let market = is_market_style(order_type);
    if !market
        && !on_grid(
            input.price_ticks,
            contract.min_price_ticks,
            contract.max_price_ticks,
            contract.tick_size,
        )
    {
        return Err(bad(
            "price_ticks must be inside the contract's price band and on its tick grid",
        ));
    }
    if !input.tif.is_empty() && !matches!(input.tif.as_str(), "GTC" | "IOC" | "FOK") {
        return Err(bad("invalid tif"));
    }
    if !input.stp.is_empty()
        && !matches!(
            input.stp.as_str(),
            "UNSPECIFIED" | "TAKER_AT_CROSS" | "MAKER"
        )
    {
        return Err(bad("invalid stp"));
    }
    let expires_at = match input.expires_at.as_deref() {
        Some(value) => {
            let parsed = DateTime::parse_from_rfc3339(value)
                .map_err(|_| bad("invalid expires_at"))?
                .with_timezone(&Utc);
            if parsed <= Utc::now() {
                return Err(bad("expires_at must be in the future"));
            }
            Some(parsed)
        }
        None => None,
    };

    // A trigger that is already satisfied would fire at once, which is almost never what was meant.
    let direction = trigger_direction(order_type, &input.side, &input.action);
    match last_trade_price(&state.pool, &input.ticker).await {
        Ok(Some(last)) if crosses(direction, last, trigger_price) => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "TRIGGER_ALREADY_CROSSED",
                &format!("the last trade price {last} has already reached the trigger {trigger_price}; a trigger fires only when the price moves to it"),
            ));
        }
        Ok(_) => {}
        Err(error) => return Err(db_error(error)),
    }

    // Caps on the key (the fired order is checked again by the order path).
    if !key.limits.is_unrestricted() {
        let own_price = if market {
            trigger_price
        } else {
            input.price_ticks
        };
        let notional = sarvex_domain::fees::trade_notional_micro(
            false,
            own_price,
            input.count,
            contract.tick_value_micro,
        );
        let used = expansion::key_daily_notional(&state.pool, &key.key_id).await;
        if let Err(violation) = sarvex_domain::guards::check_order(
            &key.limits,
            &sarvex_domain::guards::OrderContext {
                ticker: &input.ticker,
                event_ticker: &contract.event_ticker,
                count: input.count,
                notional_micro_usdc: notional,
                daily_notional_used_micro_usdc: used,
            },
        ) {
            return Err(expansion::key_limit_response(&violation));
        }
    }

    // Per-user and per-ticker caps.
    let (per_user, per_ticker): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE ticker = $2) FROM orders.trigger_orders WHERE user_id = $1 AND status IN ('PENDING', 'FIRING')",
    )
    .bind(user_id)
    .bind(&input.ticker)
    .fetch_one(&state.pool)
    .await
    .map_err(db_error)?;
    if per_user >= MAX_PENDING_PER_USER || per_ticker >= MAX_PENDING_PER_TICKER {
        return Err(error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "TRIGGER_LIMIT_EXCEEDED",
            &format!("at most {MAX_PENDING_PER_USER} pending triggers per account and {MAX_PENDING_PER_TICKER} per market"),
        ));
    }

    let trigger_id = format!("{TRIGGER_ID_PREFIX}{}", uuid::Uuid::new_v4().simple());
    // Triggers protect a position, so they reduce it unless the caller says otherwise.
    let reduce_only = input.reduce_only.unwrap_or(true);
    let order = fire_order_json(order_type, &trigger_id, &input, reduce_only);
    let inserted = sqlx::query(&format!(
        "INSERT INTO orders.trigger_orders (trigger_id, user_id, client_order_id, ticker, order_json, order_type, side, action, count, \
         price_ticks, trigger_price_ticks, trigger_direction, api_key_id, key_limits_json, expires_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) \
         ON CONFLICT (user_id, client_order_id) DO NOTHING RETURNING trigger_id"
    ))
    .bind(&trigger_id)
    .bind(user_id)
    .bind(&input.client_order_id)
    .bind(&input.ticker)
    .bind(&order)
    .bind(order_type)
    .bind(&input.side)
    .bind(&input.action)
    .bind(input.count)
    .bind(if market { 0 } else { input.price_ticks })
    .bind(trigger_price)
    .bind(direction)
    .bind(&key.key_id)
    .bind(&key.limits_json)
    .bind(expires_at)
    .fetch_optional(&state.pool)
    .await
    .map_err(db_error)?;
    if inserted.is_none() {
        return Err(error_response(
            StatusCode::CONFLICT,
            "DUPLICATE_CLIENT_ORDER_ID",
            "a trigger order with this client_order_id already exists",
        ));
    }
    let row = sqlx::query(&format!("{SELECT_TRIGGER} WHERE trigger_id = $1"))
        .bind(&trigger_id)
        .fetch_one(&state.pool)
        .await
        .map_err(db_error)?;
    Ok((
        json!({"order": trigger_json(&row), "fills": [], "reject_code": "", "reject_reason": ""}),
        StatusCode::OK,
    ))
}

// ---------------------------------------------------------------------------
// Read and cancel
// ---------------------------------------------------------------------------

pub(crate) fn is_trigger_id(order_id: &str) -> bool {
    order_id.starts_with(TRIGGER_ID_PREFIX)
}

/// `TRIGGER_PENDING` -> `PENDING`, and so on. `None` for anything that is not a trigger status.
pub(crate) fn trigger_status_filter(status: &str) -> Option<&'static str> {
    Some(match status {
        "TRIGGER_PENDING" => "PENDING",
        "TRIGGER_FIRING" => "FIRING",
        "TRIGGER_FIRED" => "FIRED",
        "TRIGGER_CANCELLED" => "CANCELLED",
        "TRIGGER_REJECTED" => "REJECTED",
        "TRIGGER_EXPIRED" => "EXPIRED",
        _ => return None,
    })
}

pub(crate) async fn list_triggers(
    pool: &PgPool,
    user_id: &str,
    ticker: &str,
    db_status: &str,
    limit: i64,
) -> Result<Vec<Value>, Response> {
    let rows = sqlx::query(&format!(
        "{SELECT_TRIGGER} WHERE user_id = $1 AND status = $2 AND ($3 = '' OR ticker = $3) ORDER BY created_at DESC LIMIT $4"
    ))
    .bind(user_id)
    .bind(db_status)
    .bind(ticker)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(trigger_json).collect())
}

pub(crate) async fn get_trigger(
    pool: &PgPool,
    user_id: &str,
    trigger_id: &str,
) -> Result<Option<Value>, Response> {
    let row = sqlx::query(&format!(
        "{SELECT_TRIGGER} WHERE trigger_id = $1 AND user_id = $2"
    ))
    .bind(trigger_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    Ok(row.as_ref().map(trigger_json))
}

/// Cancels one pending trigger. `Ok(Ok(order))` when cancelled, `Ok(Err((code, reason, order)))`
/// when it can no longer be cancelled, `Err(404)` when it does not exist for this user.
pub(crate) async fn cancel_trigger(
    pool: &PgPool,
    user_id: &str,
    trigger_id: &str,
) -> Result<Result<Value, (String, String, Value)>, Response> {
    let cancelled = sqlx::query(
        "UPDATE orders.trigger_orders SET status = 'CANCELLED', updated_at = now() \
         WHERE trigger_id = $1 AND user_id = $2 AND status = 'PENDING' RETURNING trigger_id",
    )
    .bind(trigger_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    let Some(order) = get_trigger(pool, user_id, trigger_id).await? else {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "order not found",
        ));
    };
    if cancelled.is_some() {
        return Ok(Ok(order));
    }
    let reason = match order["fired_order_id"].as_str() {
        Some(id) => format!("the trigger already fired as order {id}; cancel that order instead"),
        None => "the trigger is no longer pending".to_owned(),
    };
    Ok(Err(("ORDER_TERMINAL".to_owned(), reason, order)))
}

/// Cancels every pending trigger of a user, optionally for one ticker. Returns their ids.
pub(crate) async fn cancel_user_triggers(
    pool: &PgPool,
    user_id: &str,
    ticker: &str,
) -> Result<Vec<String>, Response> {
    sqlx::query_scalar(
        "UPDATE orders.trigger_orders SET status = 'CANCELLED', updated_at = now() \
         WHERE user_id = $1 AND status = 'PENDING' AND ($2 = '' OR ticker = $2) RETURNING trigger_id",
    )
    .bind(user_id)
    .bind(ticker)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

struct Claimed {
    trigger_id: String,
    user_id: String,
    order: Value,
    api_key_id: String,
    key_limits_json: String,
}

/// Runs for the life of the gateway. Safe with several gateways: rows are claimed with
/// `FOR UPDATE SKIP LOCKED`, and a fired order is idempotent on `trigger:<id>`.
pub(crate) async fn run_trigger_engine(state: AppState) {
    ENGINE_STARTED_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    let mut ticker = tokio::time::interval(TICK);
    let mut failures = 0u32;
    let mut ticks = 0u64;
    loop {
        ticker.tick().await;
        ticks += 1;
        // About hourly, drop old notifications (same loop: one lightweight background task).
        if ticks % PRUNE_EVERY_TICKS == 0 {
            match crate::notifications::prune(&state.pool).await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "pruned old notifications"),
                Err(error) => tracing::warn!(%error, "notification pruning failed"),
            }
        }
        match tick(&state).await {
            Ok(()) => {
                failures = 0;
                LAST_TICK_OK_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
            }
            Err(error) => {
                failures += 1;
                if failures == 1 || failures % 120 == 0 {
                    tracing::warn!(%error, "trigger engine tick failed; will retry");
                }
            }
        }
    }
}

async fn tick(state: &AppState) -> Result<(), String> {
    let pool = &state.pool;
    let sql = |e: sqlx::Error| e.to_string();

    // Housekeeping: expiry, and triggers on a contract that is no longer open.
    sqlx::query(
        "WITH done AS ( \
           UPDATE orders.trigger_orders SET status = 'EXPIRED', reject_code = 'EXPIRED', updated_at = now() \
            WHERE status = 'PENDING' AND expires_at IS NOT NULL AND expires_at <= now() \
            RETURNING trigger_id, user_id, ticker, order_type) \
         INSERT INTO gateway.notifications (user_id, kind, title, message, data) \
         SELECT user_id, 'TRIGGER_EXPIRED', 'Trigger expired', order_type || ' on ' || ticker || ' expired without firing.', \
                jsonb_build_object('trigger_id', trigger_id, 'ticker', ticker) FROM done",
    )
    .execute(pool)
    .await
    .map_err(sql)?;
    sqlx::query(
        "WITH done AS ( \
           UPDATE orders.trigger_orders t SET status = 'CANCELLED', reject_code = 'MARKET_NOT_OPEN', updated_at = now() \
             FROM refdata.contracts c WHERE t.status = 'PENDING' AND c.ticker = t.ticker AND c.state::text <> 'OPEN' \
            RETURNING t.trigger_id, t.user_id, t.ticker, t.order_type) \
         INSERT INTO gateway.notifications (user_id, kind, title, message, data) \
         SELECT user_id, 'TRIGGER_CANCELLED', 'Trigger cancelled', order_type || ' on ' || ticker || ' was cancelled because the market is no longer open.', \
                jsonb_build_object('trigger_id', trigger_id, 'ticker', ticker, 'reason', 'MARKET_NOT_OPEN') FROM done",
    )
    .execute(pool)
    .await
    .map_err(sql)?;

    // While the exchange is not OPEN nothing is claimed: an order could not be placed anyway, and
    // claiming would only burn the retry window. Triggers stay PENDING (held ones keep their
    // `held_reason`) and are picked up on the first pass after trading resumes.
    if expansion::exchange_now(pool).await.mode != sarvex_domain::exchange::ExchangeMode::Open {
        return Ok(());
    }

    // Triggers whose price has been reached. Comparing with the current last price also catches
    // anything crossed while the gateway was down.
    let tickers: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT ticker FROM orders.trigger_orders WHERE status = 'PENDING'",
    )
    .fetch_all(pool)
    .await
    .map_err(sql)?;
    let mut claimed = Vec::new();
    for ticker in tickers {
        let Some(last) = last_trade_price(pool, &ticker).await.map_err(sql)? else {
            continue;
        };
        // A held trigger was crossed before the halt: it fires now whatever the price is, exactly
        // as it would have if the exchange had stayed open.
        let rows = sqlx::query(
            "UPDATE orders.trigger_orders SET status = 'FIRING', first_claimed_at = now(), next_attempt_at = now() + make_interval(secs => $3), \
                    last_price_ticks = $2, held_reason = NULL, updated_at = now() \
             WHERE trigger_id IN ( \
               SELECT trigger_id FROM orders.trigger_orders \
                WHERE ticker = $1 AND status = 'PENDING' \
                  AND (held_reason IS NOT NULL \
                       OR (trigger_direction = 'LTE' AND $2 <= trigger_price_ticks) OR (trigger_direction = 'GTE' AND $2 >= trigger_price_ticks)) \
                ORDER BY created_at LIMIT 50 FOR UPDATE SKIP LOCKED) \
             RETURNING trigger_id, user_id, order_json, api_key_id, key_limits_json",
        )
        .bind(&ticker)
        .bind(last)
        .bind(LEASE_SECS as f64)
        .fetch_all(pool)
        .await
        .map_err(sql)?;
        claimed.extend(rows.iter().map(claimed_from_row));
    }
    // Triggers already firing whose attempt is due again: a retry after a transient refusal,
    // or a claim left behind by a gateway that stopped.
    let due = sqlx::query(
        "UPDATE orders.trigger_orders SET next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
         WHERE trigger_id IN ( \
           SELECT trigger_id FROM orders.trigger_orders \
            WHERE status = 'FIRING' AND next_attempt_at <= now() ORDER BY created_at LIMIT 50 FOR UPDATE SKIP LOCKED) \
         RETURNING trigger_id, user_id, order_json, api_key_id, key_limits_json",
    )
    .bind(LEASE_SECS as f64)
    .fetch_all(pool)
    .await
    .map_err(sql)?;
    claimed.extend(due.iter().map(claimed_from_row));

    for item in claimed {
        fire(state, item).await;
    }
    Ok(())
}

fn claimed_from_row(row: &sqlx::postgres::PgRow) -> Claimed {
    Claimed {
        trigger_id: row.get("trigger_id"),
        user_id: row.get("user_id"),
        order: row.get("order_json"),
        api_key_id: row.get("api_key_id"),
        key_limits_json: row.get("key_limits_json"),
    }
}

/// Submits the stored order and records what happened.
async fn fire(state: &AppState, item: Claimed) {
    let pool = &state.pool;
    let id = item.trigger_id.clone();
    let user_for_notice = item.user_id.clone();
    let ticker_for_notice = item.order["ticker"].as_str().unwrap_or("").to_owned();
    let reject = |code: String| async move {
        let _ = sqlx::query(
            "UPDATE orders.trigger_orders SET status = 'REJECTED', reject_code = $2, fired_at = now(), updated_at = now() WHERE trigger_id = $1",
        )
        .bind(&id)
        .bind(&code)
        .execute(pool)
        .await;
        crate::notifications::notify(
            pool,
            &user_for_notice,
            "TRIGGER_REJECTED",
            "Trigger rejected",
            &format!("Your trigger on {ticker_for_notice} fired but its order was refused ({code}). Your position was not changed."),
            json!({"trigger_id": id, "ticker": ticker_for_notice, "reject_code": code}),
        )
        .await;
    };
    let limits = match sarvex_domain::guards::KeyLimits::from_json(&item.key_limits_json) {
        Ok(limits) => limits,
        // The caps that applied when the trigger was placed cannot be read: refuse rather than guess.
        Err(_) => return reject("KEY_LIMITS_UNREADABLE".to_owned()).await,
    };
    let key = KeyContext {
        key_id: item.api_key_id.clone(),
        limits_json: item.key_limits_json.clone(),
        limits,
    };
    let input: OrderInput = match serde_json::from_value(item.order.clone()) {
        Ok(input) => input,
        Err(_) => return reject("TRIGGER_ORDER_INVALID".to_owned()).await,
    };
    let outcome = execute_order(
        state,
        &item.user_id,
        &key,
        input,
        &format!("trigger:{}", item.trigger_id),
    )
    .await;
    let (code, http_status, message, order_id) = match outcome {
        Ok((value, _)) => {
            let code = value["reject_code"].as_str().unwrap_or("").to_owned();
            let message = value["reject_reason"].as_str().unwrap_or("").to_owned();
            let order_id = value["order"]["order_id"].as_str().map(str::to_owned);
            (code, None, message, order_id)
        }
        Err(response) => {
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap_or_default();
            let parsed = serde_json::from_slice::<Value>(&body).ok();
            let code = parsed
                .as_ref()
                .and_then(|v| v["error"]["code"].as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("HTTP_{status}"));
            let message = parsed
                .as_ref()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
                .unwrap_or_default();
            (code, Some(status), message, None)
        }
    };

    if code.is_empty() {
        if let Some(order_id) = order_id {
            let _ = sqlx::query(
                "UPDATE orders.trigger_orders SET status = 'FIRED', fired_order_id = $2, fired_at = now(), updated_at = now() WHERE trigger_id = $1",
            )
            .bind(&item.trigger_id)
            .bind(&order_id)
            .execute(pool)
            .await;
            let ticker = item.order["ticker"].as_str().unwrap_or("").to_owned();
            crate::notifications::notify(
                pool,
                &item.user_id,
                "TRIGGER_FIRED",
                "Trigger fired",
                &format!("Your trigger on {ticker} fired and order {order_id} was placed."),
                json!({"trigger_id": item.trigger_id, "ticker": ticker, "fired_order_id": order_id}),
            )
            .await;
            return;
        }
    }
    match classify_refusal(&code, http_status, &message) {
        Refusal::HoldForExchange => {
            // Crossed, but the exchange is halted. Back to PENDING and held: it is not lost, it
            // fires on the first pass after trading resumes (no retry window applies), and while
            // held it can be cancelled like any pending trigger.
            let held = sqlx::query(
                "UPDATE orders.trigger_orders SET status = 'PENDING', held_reason = $2, next_attempt_at = NULL, first_claimed_at = NULL, updated_at = now() \
                 WHERE trigger_id = $1 AND status = 'FIRING'",
            )
            .bind(&item.trigger_id)
            .bind(&code)
            .execute(pool)
            .await;
            if matches!(held, Ok(result) if result.rows_affected() > 0) {
                let ticker = item.order["ticker"].as_str().unwrap_or("").to_owned();
                crate::notifications::notify(
                    pool,
                    &item.user_id,
                    "TRIGGER_HELD",
                    "Trigger held",
                    &format!("Your trigger on {ticker} was reached while the exchange is not accepting orders ({code}). It will be placed as soon as trading resumes."),
                    json!({"trigger_id": item.trigger_id, "ticker": ticker, "held_reason": code}),
                )
                .await;
            }
        }
        Refusal::RetryBriefly => {
            let still_in_window: bool = sqlx::query_scalar(
                "SELECT first_claimed_at > now() - make_interval(secs => $2) FROM orders.trigger_orders WHERE trigger_id = $1",
            )
            .bind(&item.trigger_id)
            .bind(RETRY_WINDOW_SECS as f64)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
            if still_in_window {
                let _ = sqlx::query(
                    "UPDATE orders.trigger_orders SET next_attempt_at = now() + make_interval(secs => $2), reject_code = $3, updated_at = now() WHERE trigger_id = $1",
                )
                .bind(&item.trigger_id)
                .bind(RETRY_DELAY_SECS as f64)
                .bind(&code)
                .execute(pool)
                .await;
            } else {
                reject(reject_code_for(&code, http_status, &message)).await;
            }
        }
        Refusal::Final => reject(reject_code_for(&code, http_status, &message)).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_table_for_all_four_types_long_and_short() {
        // Closing a long: SELL on LONG (or BUY on SHORT, which is the same book action).
        assert_eq!(trigger_direction("STOP_MARKET", "LONG", "SELL"), "LTE");
        assert_eq!(trigger_direction("STOP_LIMIT", "LONG", "SELL"), "LTE");
        assert_eq!(trigger_direction("TAKE_PROFIT", "LONG", "SELL"), "GTE");
        assert_eq!(
            trigger_direction("TAKE_PROFIT_LIMIT", "LONG", "SELL"),
            "GTE"
        );
        // Closing a short: BUY on LONG (or SELL on SHORT).
        assert_eq!(trigger_direction("STOP_MARKET", "LONG", "BUY"), "GTE");
        assert_eq!(trigger_direction("STOP_LIMIT", "LONG", "BUY"), "GTE");
        assert_eq!(trigger_direction("TAKE_PROFIT", "LONG", "BUY"), "LTE");
        assert_eq!(trigger_direction("TAKE_PROFIT_LIMIT", "LONG", "BUY"), "LTE");
    }

    #[test]
    fn short_side_is_the_long_book_with_the_action_flipped() {
        // Holding a short and BUYing to close is a buy on the book: a stop fires on a rise.
        assert!(!sells_on_book("SHORT", "SELL"));
        assert!(sells_on_book("SHORT", "BUY"));
        assert_eq!(trigger_direction("STOP_MARKET", "SHORT", "BUY"), "LTE");
        assert_eq!(trigger_direction("STOP_MARKET", "SHORT", "SELL"), "GTE");
        // Same book action means same direction whichever way it is written.
        for order_type in TRIGGER_TYPES {
            assert_eq!(
                trigger_direction(order_type, "LONG", "SELL"),
                trigger_direction(order_type, "SHORT", "BUY"),
                "{order_type}"
            );
            assert_eq!(
                trigger_direction(order_type, "LONG", "BUY"),
                trigger_direction(order_type, "SHORT", "SELL"),
                "{order_type}"
            );
        }
    }

    #[test]
    fn crossing_is_inclusive_and_unknown_directions_never_fire() {
        assert!(crosses("LTE", 420, 420));
        assert!(crosses("LTE", 419, 420));
        assert!(!crosses("LTE", 421, 420));
        assert!(crosses("GTE", 420, 420));
        assert!(crosses("GTE", 421, 420));
        assert!(!crosses("GTE", 419, 420));
        assert!(!crosses("SIDEWAYS", 420, 420));
    }

    #[test]
    fn only_the_four_trigger_types_are_trigger_types() {
        for t in TRIGGER_TYPES {
            assert!(is_trigger_type(t));
        }
        for t in ["LIMIT", "MARKET", "STOP", "stop_market", ""] {
            assert!(!is_trigger_type(t));
        }
        assert!(is_market_style("STOP_MARKET") && is_market_style("TAKE_PROFIT"));
        assert!(!is_market_style("STOP_LIMIT") && !is_market_style("TAKE_PROFIT_LIMIT"));
    }

    #[test]
    fn price_grid_and_band_checks() {
        assert!(on_grid(430, 1, 2000, 1));
        assert!(!on_grid(0, 1, 2000, 1));
        assert!(!on_grid(2001, 1, 2000, 1));
        assert!(on_grid(430, 1, 2000, 10));
        assert!(!on_grid(435, 1, 2000, 10));
        assert!(!on_grid(430, 1, 2000, 0));
    }

    #[test]
    fn refusals_are_classified() {
        // A halt holds the trigger instead of rejecting it, however long it lasts.
        assert_eq!(classify_refusal("EXCHANGE_CANCEL_ONLY", Some(503), ""), Refusal::HoldForExchange);
        assert_eq!(classify_refusal("EXCHANGE_CLOSED", Some(503), ""), Refusal::HoldForExchange);
        // Transient refusals are retried briefly.
        assert_eq!(classify_refusal("MARKET_NOT_AVAILABLE", Some(400), ""), Refusal::RetryBriefly);
        assert_eq!(classify_refusal("UNAVAILABLE", Some(503), "risk-svc restarting"), Refusal::RetryBriefly);
        assert_eq!(classify_refusal("INTERNAL", Some(502), "ledger timeout"), Refusal::RetryBriefly);
        assert_eq!(classify_refusal("DEADLINE_EXCEEDED", Some(504), ""), Refusal::RetryBriefly);
        // Insufficient funds is a 502 but permanent: rejected at once, with its own code.
        assert_eq!(classify_refusal("INTERNAL", Some(502), "hold placement failed: insufficient funds"), Refusal::Final);
        assert_eq!(classify_refusal("INTERNAL", Some(502), "Insufficient Funds"), Refusal::Final, "case-insensitive");
        assert_eq!(reject_code_for("INTERNAL", Some(502), "insufficient funds"), "INSUFFICIENT_FUNDS");
        assert_eq!(reject_code_for("HOLD_FAILED", None, "insufficient funds"), "HOLD_FAILED", "only the 502 form is renamed");
        assert_eq!(reject_code_for("", None, ""), "NO_ORDER_RETURNED");
        // Everything else is final.
        assert_eq!(classify_refusal("KEY_LIMIT_EXCEEDED", Some(403), ""), Refusal::Final);
        assert_eq!(classify_refusal("POSITION_LIMIT_EXCEEDED", None, ""), Refusal::Final);
        assert_eq!(classify_refusal("CONTRACT_NOT_OPEN", None, ""), Refusal::Final);
    }

    #[test]
    fn heartbeat_reports_a_stalled_engine() {
        let now = 1_800_000_000_000;
        assert!(!heartbeat_status(0, 0, now).0, "never started");
        assert!(heartbeat_status(now - 2_000, 0, now).0, "just started: grace period");
        assert!(!heartbeat_status(now - 60_000, 0, now).0, "started a minute ago and never completed a pass");
        assert!(heartbeat_status(now - 60_000, now - 400, now).0);
        let (healthy, message) = heartbeat_status(now - 60_000, now - 30_000, now);
        assert!(!healthy, "no pass for 30 s");
        assert!(message.contains("30.0s"), "{message}");
        assert!(heartbeat_status(now - 60_000, now - HEARTBEAT_STALE_MS, now).0, "the boundary counts as healthy");
    }

    #[test]
    fn trigger_status_filters_map_to_database_values() {
        assert_eq!(trigger_status_filter("TRIGGER_PENDING"), Some("PENDING"));
        assert_eq!(trigger_status_filter("TRIGGER_FIRED"), Some("FIRED"));
        assert_eq!(trigger_status_filter("OPEN"), None);
        assert!(is_trigger_id("trg_abc") && !is_trigger_id("ord_abc"));
    }
}
