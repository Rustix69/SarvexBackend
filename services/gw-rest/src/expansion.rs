//! API expansion, Phase A (see API_EXPANSION_PLAN.md).
//!
//! Everything here is additive: new routes over existing engine calls, plus read-only SQL
//! over `orders.fills` and `settlement.*` for market history. Handlers reuse the gateway's
//! idempotency, auth and error helpers from `main.rs`.

use super::*;
use sarvex_contracts::sarvex::v1::AmendOrderRequest;
use sarvex_domain::fees::FeeSchedule;
use sarvex_domain::exchange::{refusal_message, ExchangeMode, ExchangeOp};
use sarvex_domain::guards::{GuardViolation, KeyLimits, KEY_LIMIT_EXCEEDED};
use std::future::Future;

pub(crate) const MAX_BATCH_ORDERS: usize = 20;
pub(crate) const MAX_BATCH_CANCELS: usize = 50;
const MAX_CANDLES: i64 = 1_000;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

pub(crate) fn key_limit_response(violation: &GuardViolation) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"error": {"code": KEY_LIMIT_EXCEEDED, "message": violation.message, "limit": violation.limit}})),
    )
        .into_response()
}

/// Client address as reported by the edge proxy (`X-Forwarded-For` first hop, then `X-Real-IP`).
pub(crate) fn client_ip(headers: &HeaderMap) -> Option<String> {
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    forwarded
        .or_else(|| headers.get("x-real-ip").and_then(|value| value.to_str().ok()).map(str::trim).filter(|value| !value.is_empty()))
        .map(str::to_owned)
}

pub(crate) fn parse_limits_input(input: Option<&Value>) -> Result<KeyLimits, Response> {
    match input {
        None | Some(Value::Null) => Ok(KeyLimits::default()),
        Some(value) => KeyLimits::from_json(&value.to_string())
            .map_err(|message| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message)),
    }
}

/// Notional this key has submitted today; 0 when the key has no id or the lookup fails
/// (the router holds the authoritative counter).
pub(crate) async fn key_daily_notional(pool: &PgPool, key_id: &str) -> i64 {
    if key_id.is_empty() {
        return 0;
    }
    sqlx::query_scalar::<_, i64>("SELECT notional_micro_usdc FROM orders.key_daily_usage WHERE api_key_id=$1 AND usage_date=(now() AT TIME ZONE 'utc')::date")
        .bind(key_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
}

fn db_error(error: sqlx::Error) -> Response {
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string())
}

/// Runs `work` once per (user, path, Idempotency-Key): replays a stored result, otherwise
/// executes, stores and returns it.
pub(crate) async fn idempotent<F, Fut>(state: &AppState, user_id: &str, path: &str, key: &str, body: &Value, work: F) -> Response
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(Value, StatusCode), Response>>,
{
    match replay_idempotency(&state.pool, user_id, "POST", path, key, body).await {
        Ok(Some(response)) | Err(response) => return response,
        Ok(None) => {}
    }
    let outcome = async {
        let (value, status) = match work().await {
            Ok(result) => result,
            Err(response) => return response,
        };
        if let Err(response) = store_idempotency(&state.pool, user_id, "POST", path, key, body, &value, status).await {
            return response;
        }
        (status, Json(value)).into_response()
    }
    .await;
    finalize_idempotency(&state.pool, user_id, "POST", path, key, body, outcome).await
}

async fn working_orders(state: &AppState, user_id: &str, ticker: &str) -> Result<Vec<Order>, tonic::Status> {
    let mut out = Vec::new();
    for status in [OrderStatus::Open, OrderStatus::Partial, OrderStatus::Pending] {
        let mut cursor = String::new();
        loop {
            let page = rpc(state.orders.clone().list_orders(ListOrdersRequest {
                user_id: user_id.to_owned(),
                ticker: ticker.to_owned(),
                status: status as i32,
                limit: 500,
                cursor: cursor.clone(),
            }))
            .await?;
            let done = page.next_cursor.is_empty() || page.orders.is_empty();
            cursor = page.next_cursor;
            out.extend(page.orders);
            if done {
                break;
            }
        }
    }
    Ok(out)
}

/// Cancels each order; returns `(cancelled ids, [(id, reject_code)])`.
async fn cancel_many(state: &AppState, user_id: &str, order_ids: &[String]) -> (Vec<String>, Vec<Value>) {
    let mut cancelled = Vec::new();
    let mut failed = Vec::new();
    for order_id in order_ids {
        if crate::triggers::is_trigger_id(order_id) {
            match crate::triggers::cancel_trigger(&state.pool, user_id, order_id).await {
                Ok(Ok(_)) => cancelled.push(order_id.clone()),
                Ok(Err((code, reason, _))) => failed.push(json!({"order_id": order_id, "reject_code": code, "reject_reason": reason})),
                Err(response) => failed.push(json!({"order_id": order_id, "reject_code": "NOT_FOUND", "reject_reason": format!("HTTP {}", response.status().as_u16())})),
            }
            continue;
        }
        match rpc(state.orders.clone().cancel_order(CancelOrderRequest {
            user_id: user_id.to_owned(),
            order_id: order_id.clone(),
            client_order_id: String::new(),
        }))
        .await
        {
            Ok(response) if response.reject_code.is_empty() => cancelled.push(order_id.clone()),
            Ok(response) => failed.push(json!({"order_id": order_id, "reject_code": response.reject_code, "reject_reason": response.reject_reason})),
            Err(status) => failed.push(json!({"order_id": order_id, "reject_code": format!("{:?}", status.code()).to_uppercase(), "reject_reason": status.message()})),
        }
    }
    (cancelled, failed)
}

// ---------------------------------------------------------------------------
// Exchange metadata and fees
// ---------------------------------------------------------------------------

pub(crate) async fn get_time() -> Response {
    let now = Utc::now();
    Json(json!({"server_time": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), "epoch_ms": now.timestamp_millis()})).into_response()
}

#[derive(Debug, Clone)]
pub(crate) struct ExchangeNow {
    pub mode: ExchangeMode,
    pub configured: ExchangeMode,
    pub in_maintenance: bool,
    pub message: String,
    pub maintenance_starts_at: Option<DateTime<Utc>>,
    pub maintenance_ends_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl Default for ExchangeNow {
    fn default() -> Self {
        Self { mode: ExchangeMode::Open, configured: ExchangeMode::Open, in_maintenance: false, message: String::new(), maintenance_starts_at: None, maintenance_ends_at: None, updated_at: None }
    }
}

static EXCHANGE_CACHE: std::sync::Mutex<Option<(Instant, ExchangeNow)>> = std::sync::Mutex::new(None);

/// The exchange mode in force, cached for one second so the order path never waits on it.
/// Before migration 000026 the view is absent and the exchange is treated as OPEN; the router
/// is the authority in any case.
pub(crate) async fn exchange_now(pool: &PgPool) -> ExchangeNow {
    if let Ok(cache) = EXCHANGE_CACHE.lock() {
        if let Some((at, state)) = cache.as_ref() {
            if at.elapsed() < Duration::from_secs(1) {
                return state.clone();
            }
        }
    }
    let row = sqlx::query("SELECT effective_mode, mode, in_maintenance, message, maintenance_starts_at, maintenance_ends_at, updated_at FROM orders.exchange_status_now")
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    let state = match row {
        Some(row) => ExchangeNow {
            // An unreadable mode is treated as CLOSED: never guess OPEN from bad data.
            mode: ExchangeMode::parse(&row.get::<String, _>("effective_mode")).unwrap_or(ExchangeMode::Closed),
            configured: ExchangeMode::parse(&row.get::<String, _>("mode")).unwrap_or(ExchangeMode::Closed),
            in_maintenance: row.get("in_maintenance"),
            message: row.get("message"),
            maintenance_starts_at: row.get("maintenance_starts_at"),
            maintenance_ends_at: row.get("maintenance_ends_at"),
            updated_at: row.get("updated_at"),
        },
        None => ExchangeNow::default(),
    };
    if let Ok(mut cache) = EXCHANGE_CACHE.lock() {
        *cache = Some((Instant::now(), state.clone()));
    }
    state
}

/// The response for an operation the current mode does not allow: `503` with a stable code,
/// and `Retry-After` when a maintenance window says when trading resumes.
pub(crate) fn exchange_refusal(code: &str, state: &ExchangeNow, now: DateTime<Utc>) -> Response {
    let body = Json(json!({"error": {
        "code": code,
        "message": refusal_message(code, &state.message),
        "mode": state.mode.as_str(),
        "maintenance_ends_at": if state.in_maintenance { state.maintenance_ends_at } else { None },
    }}));
    let retry_after = state.maintenance_ends_at.filter(|_| state.in_maintenance).map(|ends| (ends - now).num_seconds().max(1));
    match retry_after {
        Some(seconds) => (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, seconds.to_string())], body).into_response(),
        None => (StatusCode::SERVICE_UNAVAILABLE, body).into_response(),
    }
}

/// First check of the exchange mode (the router repeats it as the authority).
pub(crate) async fn exchange_gate(pool: &PgPool, op: ExchangeOp) -> Result<(), Response> {
    let state = exchange_now(pool).await;
    state.mode.check(op).map_err(|code| exchange_refusal(code, &state, Utc::now()))
}

fn exchange_status_json(state: &ExchangeNow) -> Value {
    json!({
        "mode": state.mode.as_str(),
        "configured_mode": state.configured.as_str(),
        "exchange_active": state.mode != ExchangeMode::Closed,
        "trading_active": state.mode.trading_active(),
        "new_orders_allowed": state.mode.check(ExchangeOp::NewOrder).is_ok(),
        "cancels_allowed": state.mode.check(ExchangeOp::Cancel).is_ok(),
        "in_maintenance": state.in_maintenance,
        "message": state.message,
        "maintenance_starts_at": state.maintenance_starts_at,
        "maintenance_ends_at": state.maintenance_ends_at,
        "updated_at": state.updated_at,
    })
}

async fn exchange_status_value(pool: &PgPool) -> Value {
    exchange_status_json(&exchange_now(pool).await)
}

pub(crate) async fn get_exchange_status(State(state): State<AppState>) -> Response {
    let mut value = exchange_status_value(&state.pool).await;
    value["protocol_version"] = json!("v1");
    value["server_time"] = json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    Json(value).into_response()
}

pub(crate) async fn get_exchange_schedule(State(state): State<AppState>) -> Response {
    let rows = sqlx::query("SELECT ticker, event_ticker, close_at, expected_resolution_at FROM refdata.contracts WHERE state='OPEN' AND close_at IS NOT NULL AND close_at > now() AND close_at < now() + interval '7 days' ORDER BY close_at LIMIT 200")
        .fetch_all(&state.pool)
        .await;
    let closing: Vec<Value> = match rows {
        Ok(rows) => rows
            .iter()
            .map(|row| json!({
                "ticker": row.get::<String, _>("ticker"),
                "event_ticker": row.get::<String, _>("event_ticker"),
                "close_at": row.get::<Option<DateTime<Utc>>, _>("close_at"),
                "expected_resolution_at": row.get::<Option<DateTime<Utc>>, _>("expected_resolution_at"),
            }))
            .collect(),
        Err(error) => return db_error(error),
    };
    Json(json!({
        "trading_hours": "24x7",
        "status": exchange_status_value(&state.pool).await,
        "contracts_closing_next_7d": closing,
    }))
    .into_response()
}

pub(crate) fn fees_json(schedule: &FeeSchedule) -> Value {
    json!({
        "taker_fee_bps": schedule.taker_fee_bps,
        "maker_fee_bps": schedule.maker_fee_bps,
        "maker_incentive_bps": schedule.maker_incentive_bps,
        "fee_basis": "the price of the side you trade, in micro-USDC. Binary: what you pay to open plus what you receive to close (buy YES at 51 = 51c, buy NO at 49 = 49c, sell YES you hold at 55 = 55c), x 10000 x count. Futures: price_ticks x tick_value_micro x count",
        "rounding": "taker fee rounded up to the micro; maker incentive rounded down, paid daily",
        "example": {
            "notional_micro_usdc": 5_100_000,
            "taker_fee_micro_usdc": schedule.taker_fee_micro(5_100_000),
            "maker_incentive_micro_usdc": schedule.maker_incentive_micro(5_100_000),
        },
    })
}

pub(crate) async fn get_fees() -> Response {
    Json(fees_json(&FeeSchedule::current())).into_response()
}

pub(crate) async fn get_account_fees(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let row = sqlx::query(
        "SELECT \
           COALESCE(SUM(CASE WHEN taker_user_id=$1 THEN count END),0)::bigint AS taker_contracts, \
           COALESCE(SUM(CASE WHEN maker_user_id=$1 THEN count END),0)::bigint AS maker_contracts, \
           COALESCE(SUM(CASE WHEN taker_user_id=$1 THEN taker_fee_micro_usdc END),0)::bigint AS taker_fees, \
           COALESCE(SUM(CASE WHEN maker_user_id=$1 THEN maker_fee_micro_usdc END),0)::bigint AS maker_fees, \
           COUNT(*)::bigint AS fills \
         FROM orders.fills WHERE (taker_user_id=$1 OR maker_user_id=$1) AND created_at > now() - interval '30 days'",
    )
    .bind(&user_id)
    .fetch_one(&state.pool)
    .await;
    match row {
        Ok(row) => Json(json!({
            "user_id": user_id,
            "window": "30d",
            "schedule": fees_json(&FeeSchedule::current()),
            "taker_contracts": row.get::<i64, _>("taker_contracts"),
            "maker_contracts": row.get::<i64, _>("maker_contracts"),
            "taker_fees_paid_micro_usdc": row.get::<i64, _>("taker_fees"),
            "maker_fees_paid_micro_usdc": row.get::<i64, _>("maker_fees"),
            "fills": row.get::<i64, _>("fills"),
        }))
        .into_response(),
        Err(error) => db_error(error),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct IncentivesQuery {
    limit: Option<i64>,
}

/// The caller's daily maker incentives, newest first (zero days included).
pub(crate) async fn list_account_incentives(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<IncentivesQuery>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let rows = sqlx::query(
        "SELECT incentive_date, maker_notional_micro_usdc, maker_fills, incentive_bps, incentive_micro_usdc, paid_at \
         FROM orders.maker_incentives WHERE user_id=$1 ORDER BY incentive_date DESC LIMIT $2",
    )
    .bind(&user_id)
    .bind(query.limit.unwrap_or(90).clamp(1, 366))
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            let total: i64 = rows.iter().filter(|row| row.get::<Option<DateTime<Utc>>, _>("paid_at").is_some()).map(|row| row.get::<i64, _>("incentive_micro_usdc")).sum();
            Json(json!({
                "maker_incentive_bps": FeeSchedule::current().maker_incentive_bps,
                "total_paid_micro_usdc": total,
                "incentives": rows.iter().map(|row| json!({
                    "date": row.get::<chrono::NaiveDate, _>("incentive_date").to_string(),
                    "maker_notional_micro_usdc": row.get::<i64, _>("maker_notional_micro_usdc"),
                    "maker_fills": row.get::<i64, _>("maker_fills"),
                    "incentive_bps": row.get::<i32, _>("incentive_bps"),
                    "incentive_micro_usdc": row.get::<i64, _>("incentive_micro_usdc"),
                    "paid_at": row.get::<Option<DateTime<Utc>>, _>("paid_at"),
                })).collect::<Vec<_>>(),
            }))
            .into_response()
        }
        Err(error) => db_error(error),
    }
}

// ---------------------------------------------------------------------------
// Orders: amend, batch, cancel-batch, cancel-all, close position
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct AmendInput {
    #[serde(default)]
    price_ticks: Option<i64>,
    #[serde(default)]
    count: Option<i64>,
    /// When the engine cannot amend in place, cancel and submit a replacement (default true).
    #[serde(default)]
    allow_cancel_replace: Option<bool>,
}

fn side_name(side: i32) -> &'static str {
    match Side::try_from(side).unwrap_or(Side::Unspecified) {
        Side::Yes => "YES",
        Side::No => "NO",
        Side::Long => "LONG",
        Side::Short => "SHORT",
        Side::Unspecified => "",
    }
}

fn action_name(action: i32) -> &'static str {
    if action == Action::Sell as i32 { "SELL" } else { "BUY" }
}

fn stp_name(stp: i32) -> &'static str {
    match SelfTradePreventionType::try_from(stp).unwrap_or(SelfTradePreventionType::Unspecified) {
        SelfTradePreventionType::TakerAtCross => "TAKER_AT_CROSS",
        SelfTradePreventionType::Maker => "MAKER",
        _ => "UNSPECIFIED",
    }
}

/// What a replacement order inherits from the order it replaces: the expiry time as RFC 3339
/// (or none), or an error when that time has already passed, in which case the original must
/// not be cancelled because the replacement could never be placed.
pub(crate) fn inherited_expiry(expires_at: Option<&Timestamp>, now: DateTime<Utc>) -> Result<Option<String>, &'static str> {
    let Some(ts) = expires_at else { return Ok(None) };
    if ts.seconds == 0 && ts.nanos == 0 {
        return Ok(None);
    }
    let Some(at) = DateTime::<Utc>::from_timestamp(ts.seconds, ts.nanos.max(0) as u32) else {
        return Ok(None);
    };
    // Leave room for the cancel and the new submit to complete before the deadline.
    if at <= now + chrono::Duration::seconds(1) {
        return Err("the order is at or past its expires_at; it cannot be amended");
    }
    Ok(Some(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}

fn tif_name(tif: i32) -> &'static str {
    match TimeInForce::try_from(tif).unwrap_or(TimeInForce::Gtc) {
        TimeInForce::Ioc => "IOC",
        TimeInForce::Fok => "FOK",
        _ => "GTC",
    }
}

pub(crate) async fn amend_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
    Json(input): Json<AmendInput>,
) -> Response {
    let (user_id, key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) = exchange_gate(&state.pool, ExchangeOp::NewOrder).await {
        return response;
    }
    if input.price_ticks.is_none() && input.count.is_none() {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "provide price_ticks, count, or both");
    }
    if input.price_ticks.is_some_and(|value| value <= 0) || input.count.is_some_and(|value| value <= 0) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "price_ticks and count must be positive");
    }
    let path = format!("/v1/orders/{order_id}/amend");
    let body = json!(&input);
    let state_ref = &state;
    let response = idempotent(state_ref, &user_id, &path, &idempotency_key, &body, || async {
        let existing = rpc(state_ref.orders.clone().get_order(GetOrderRequest {
            user_id: user_id.clone(),
            key: Some(get_order_request::Key::OrderId(order_id.clone())),
        }))
        .await
        .map_err(grpc_error)?;
        let new_price = input.price_ticks.unwrap_or(existing.price_ticks);
        let new_count = input.count.unwrap_or(existing.count);
        let amended = rpc(state_ref.orders.clone().amend_order(AmendOrderRequest {
            user_id: user_id.clone(),
            order_id: order_id.clone(),
            new_price_ticks: new_price,
            new_count,
        }))
        .await
        .map_err(grpc_error)?;
        if amended.reject_code.is_empty() {
            return Ok((
                json!({"amended_via": "IN_PLACE", "order": amended.order.as_ref().map(order_json), "reject_code": "", "reject_reason": ""}),
                StatusCode::OK,
            ));
        }
        let replaceable = matches!(amended.reject_code.as_str(), "HOLD_RECONCILIATION_REQUIRED" | "AMEND_NOT_SUPPORTED");
        if !replaceable || !input.allow_cancel_replace.unwrap_or(true) {
            return Ok((
                json!({"amended_via": "NONE", "order": amended.order.as_ref().map(order_json), "reject_code": amended.reject_code, "reject_reason": "the order was not changed"}),
                StatusCode::BAD_REQUEST,
            ));
        }
        // Cancel and replace: the remaining quantity is re-submitted as a new order (new
        // order_id, queue priority lost). Both legs are reported.
        let remaining_target = new_count - existing.filled_count;
        if remaining_target <= 0 {
            return Ok((
                json!({"amended_via": "NONE", "order": order_json(&existing), "reject_code": "COUNT_BELOW_FILLED", "reject_reason": "count is not above the filled quantity"}),
                StatusCode::BAD_REQUEST,
            ));
        }
        // The replacement keeps the original's expiry and self-trade setting. Work the expiry
        // out before cancelling: if it has passed, a replacement could not be placed.
        let expires_at = match inherited_expiry(existing.expires_at.as_ref(), Utc::now()) {
            Ok(value) => value,
            Err(reason) => {
                return Ok((
                    json!({"amended_via": "NONE", "order": order_json(&existing), "reject_code": "ORDER_EXPIRING", "reject_reason": reason}),
                    StatusCode::BAD_REQUEST,
                ));
            }
        };
        let cancelled = rpc(state_ref.orders.clone().cancel_order(CancelOrderRequest {
            user_id: user_id.clone(),
            order_id: order_id.clone(),
            client_order_id: String::new(),
        }))
        .await
        .map_err(grpc_error)?;
        if !cancelled.reject_code.is_empty() {
            return Ok((
                json!({"amended_via": "NONE", "order": cancelled.order.as_ref().map(order_json), "reject_code": cancelled.reject_code, "reject_reason": "the original order could not be cancelled"}),
                StatusCode::BAD_REQUEST,
            ));
        }
        let replacement = OrderInput {
            client_order_id: prefixed_client_id("amend-", &idempotency_key),
            ticker: existing.ticker.clone(),
            side: side_name(existing.side).to_owned(),
            action: action_name(existing.action).to_owned(),
            order_type: Some("LIMIT".to_owned()),
            type_alias: None,
            price_ticks: new_price,
            count: remaining_target,
            tif: tif_name(existing.tif).to_owned(),
            post_only: existing.post_only,
            reduce_only: Some(existing.reduce_only),
            stp: stp_name(existing.stp).to_owned(),
            expires_at,
            trigger_price_ticks: None,
        };
        let replace_key = format!("{idempotency_key}:replace");
        let (mut value, status) = match execute_order(state_ref, &user_id, &key, replacement, &replace_key).await {
            Ok(result) => result,
            Err(response) => {
                let code = response.status();
                return Ok((
                    json!({"amended_via": "CANCEL_REPLACE", "cancelled_order": cancelled.order.as_ref().map(order_json), "order": null, "reject_code": "REPLACEMENT_FAILED", "reject_reason": format!("the original order was cancelled but the replacement was refused (HTTP {})", code.as_u16())}),
                    StatusCode::BAD_REQUEST,
                ));
            }
        };
        value["amended_via"] = json!("CANCEL_REPLACE");
        value["cancelled_order"] = json!(cancelled.order.as_ref().map(order_json));
        Ok((value, status))
    })
    .await;
    response
}

/// Charges the remaining `items - 1` units of a batch (the request itself already cost one).
/// Callers the rate limiter exempts carry no handle and are not charged.
pub(crate) fn charge_batch(charge: Option<&axum::Extension<crate::rate_limit::RateCharge>>, items: usize) -> Result<(), Response> {
    let Some(axum::Extension(charge)) = charge else { return Ok(()) };
    let extra = items.saturating_sub(1) as u32;
    charge.extra(extra).map_err(|retry_after| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, retry_after.to_string())],
            Json(json!({"error": {
                "code": "RATE_LIMITED",
                "message": format!("this batch of {items} does not fit in your remaining write allowance for this minute; each item in a batch counts as one request"),
                "retry_after_seconds": retry_after,
            }})),
        )
            .into_response()
    })
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct BatchInput {
    orders: Vec<OrderInput>,
}

/// Validates batch shape before anything is sent. Returns an error message when invalid.
pub(crate) fn validate_batch(count: usize, client_ids: &[&str]) -> Result<(), String> {
    if count == 0 {
        return Err("orders must contain at least one order".to_owned());
    }
    if count > MAX_BATCH_ORDERS {
        return Err(format!("at most {MAX_BATCH_ORDERS} orders per batch"));
    }
    let mut seen = std::collections::HashSet::new();
    for id in client_ids {
        if id.trim().is_empty() {
            return Err("every order in a batch needs a client_order_id".to_owned());
        }
        if !seen.insert(*id) {
            return Err(format!("duplicate client_order_id {id} in batch"));
        }
    }
    Ok(())
}

pub(crate) async fn batch_orders(
    State(state): State<AppState>,
    headers: HeaderMap,
    charge: Option<axum::Extension<crate::rate_limit::RateCharge>>,
    body: Result<Json<BatchInput>, JsonRejection>,
) -> Response {
    let Ok(Json(input)) = body else {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid JSON request body");
    };
    let (user_id, key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let client_ids: Vec<&str> = input.orders.iter().map(|order| order.client_order_id.as_str()).collect();
    if let Err(message) = validate_batch(input.orders.len(), &client_ids) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message);
    }
    if let Err(response) = exchange_gate(&state.pool, ExchangeOp::NewOrder).await {
        return response;
    }
    // A batch of N orders costs N against the write limit, not 1. Checked before anything is
    // sent, and all or nothing: a batch that does not fit places no orders and costs nothing.
    if let Err(response) = charge_batch(charge.as_ref(), input.orders.len()) {
        return response;
    }
    let body = json!(&input);
    let state_ref = &state;
    let response = idempotent(state_ref, &user_id, "/v1/orders/batch", &idempotency_key, &body, || async {
        let mut results = Vec::with_capacity(input.orders.len());
        let mut accepted = 0usize;
        for (index, order) in input.orders.into_iter().enumerate() {
            let item_key = format!("{idempotency_key}:{index}");
            match execute_order(state_ref, &user_id, &key, order, &item_key).await {
                Ok((value, status)) => {
                    if status == StatusCode::OK {
                        accepted += 1;
                    }
                    results.push(json!({"index": index, "status": status.as_u16(), "body": value}));
                }
                Err(response) => {
                    let status = response.status();
                    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await.unwrap_or_default();
                    let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"error": {"code": "ERROR", "message": "order failed"}}));
                    results.push(json!({"index": index, "status": status.as_u16(), "body": value}));
                }
            }
        }
        let total = results.len();
        Ok((json!({"results": results, "accepted": accepted, "failed": total - accepted}), StatusCode::OK))
    })
    .await;
    response
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CancelBatchInput {
    order_ids: Vec<String>,
}

pub(crate) async fn cancel_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    charge: Option<axum::Extension<crate::rate_limit::RateCharge>>,
    Json(input): Json<CancelBatchInput>,
) -> Response {
    let (user_id, _key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if input.order_ids.is_empty() || input.order_ids.len() > MAX_BATCH_CANCELS {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("order_ids must contain 1-{MAX_BATCH_CANCELS} ids"));
    }
    if let Err(response) = exchange_gate(&state.pool, ExchangeOp::Cancel).await {
        return response;
    }
    // Each cancel in the batch counts against the caller's write limit.
    if let Err(response) = charge_batch(charge.as_ref(), input.order_ids.len()) {
        return response;
    }
    let body = json!(&input);
    let state_ref = &state;
    idempotent(state_ref, &user_id, "/v1/orders/cancel-batch", &idempotency_key, &body, || async {
        let (cancelled, failed) = cancel_many(state_ref, &user_id, &input.order_ids).await;
        Ok((json!({"cancelled": cancelled, "failed": failed}), StatusCode::OK))
    })
    .await
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct CancelAllInput {
    #[serde(default)]
    ticker: Option<String>,
}

pub(crate) async fn cancel_all(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<CancelAllInput>>,
) -> Response {
    let input = body.map(|Json(value)| value).unwrap_or_default();
    let (user_id, _key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) = exchange_gate(&state.pool, ExchangeOp::Cancel).await {
        return response;
    }
    let body = json!(&input);
    let state_ref = &state;
    idempotent(state_ref, &user_id, "/v1/orders/cancel-all", &idempotency_key, &body, || async {
        let ticker = input.ticker.clone().unwrap_or_default();
        let orders = working_orders(state_ref, &user_id, ticker.trim()).await.map_err(grpc_error)?;
        let ids: Vec<String> = orders.into_iter().map(|order| order.order_id).collect();
        let (mut cancelled, failed) = cancel_many(state_ref, &user_id, &ids).await;
        // Pending trigger orders are working orders too.
        cancelled.extend(crate::triggers::cancel_user_triggers(&state_ref.pool, &user_id, ticker.trim()).await?);
        Ok((json!({"ticker": input.ticker, "cancelled": cancelled, "failed": failed}), StatusCode::OK))
    })
    .await
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct ClosePositionInput {
    /// Contracts to close; defaults to the whole position.
    #[serde(default)]
    count: Option<i64>,
    /// Limit price in ticks for the closing side; omit for a market (IOC) close.
    #[serde(default)]
    price_ticks: Option<i64>,
}

/// The order that closes `net_qty` of a position: sell the side held.
/// Returns `(side, count)`; `None` when there is nothing to close.
pub(crate) fn closing_order(is_binary: bool, net_qty: i64, requested: Option<i64>) -> Option<(&'static str, i64)> {
    if net_qty == 0 {
        return None;
    }
    let held = net_qty.abs();
    let count = requested.unwrap_or(held).min(held);
    if count <= 0 {
        return None;
    }
    let side = match (is_binary, net_qty > 0) {
        (true, true) => "YES",
        (true, false) => "NO",
        (false, true) => "LONG",
        (false, false) => "SHORT",
    };
    Some((side, count))
}

pub(crate) async fn close_position(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(ticker): Path<String>,
    body: Option<Json<ClosePositionInput>>,
) -> Response {
    let input = body.map(|Json(value)| value).unwrap_or_default();
    let (user_id, key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if input.count.is_some_and(|value| value <= 0) || input.price_ticks.is_some_and(|value| value <= 0) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "count and price_ticks must be positive");
    }
    let path = format!("/v1/positions/{ticker}/close");
    let body = json!(&input);
    let state_ref = &state;
    idempotent(state_ref, &user_id, &path, &idempotency_key, &body, || async {
        let contract = rpc(state_ref.refdata.clone().get_contract(GetContractRequest { ticker: ticker.clone() }))
            .await
            .map_err(grpc_error)?;
        let position = rpc(state_ref.positions.clone().get_position(GetPositionRequest { user_id: user_id.clone(), ticker: ticker.clone() }))
            .await
            .map_err(grpc_error)?;
        let is_binary = ContractKind::try_from(contract.kind).ok() == Some(ContractKind::Binary);
        let Some((side, count)) = closing_order(is_binary, position.net_qty, input.count) else {
            return Err(error_response(StatusCode::BAD_REQUEST, "NO_POSITION", "there is no open position to close on this contract"));
        };
        let order = OrderInput {
            client_order_id: prefixed_client_id("close-", &idempotency_key),
            ticker: ticker.clone(),
            side: side.to_owned(),
            action: "SELL".to_owned(),
            order_type: Some(if input.price_ticks.is_some() { "LIMIT" } else { "MARKET" }.to_owned()),
            type_alias: None,
            price_ticks: input.price_ticks.unwrap_or(0),
            count,
            tif: if input.price_ticks.is_some() { "GTC".to_owned() } else { "IOC".to_owned() },
            post_only: false,
            reduce_only: Some(true),
            stp: String::new(),
            expires_at: None,
            trigger_price_ticks: None,
        };
        let (mut value, status) = execute_order(state_ref, &user_id, &key, order, &format!("{idempotency_key}:close")).await?;
        value["position_before"] = position_json(&position);
        value["closing"] = json!({"side": side, "action": "SELL", "count": count});
        Ok((value, status))
    })
    .await
}

// ---------------------------------------------------------------------------
// Dead man's switch
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CancelAfterInput {
    seconds: i64,
}

async fn cancel_after_state(pool: &PgPool, user_id: &str) -> Result<Value, sqlx::Error> {
    let row = sqlx::query("SELECT fire_at, seconds, armed_at FROM orders.cancel_after WHERE user_id=$1")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(match row {
        Some(row) => json!({
            "armed": true,
            "seconds": row.get::<i32, _>("seconds"),
            "cancel_at": row.get::<DateTime<Utc>, _>("fire_at"),
            "armed_at": row.get::<DateTime<Utc>, _>("armed_at"),
        }),
        None => json!({"armed": false, "seconds": 0, "cancel_at": null, "armed_at": null}),
    })
}

pub(crate) async fn get_cancel_after(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match cancel_after_state(&state.pool, &user_id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => db_error(error),
    }
}

/// Arms (or with `seconds: 0` disarms) the dead man's switch. The deadline is kept and fired
/// by order-router, so it works even if this gateway is down. While armed, every order the
/// user places pushes it out again; if it lapses, every working order is cancelled.
pub(crate) async fn set_cancel_after(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CancelAfterInput>,
) -> Response {
    let (user_id, _key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !(0..=3600).contains(&input.seconds) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "seconds must be between 0 and 3600 (0 disarms)");
    }
    let result = if input.seconds == 0 {
        sqlx::query("DELETE FROM orders.cancel_after WHERE user_id=$1").bind(&user_id).execute(&state.pool).await
    } else {
        sqlx::query(
            "INSERT INTO orders.cancel_after (user_id, fire_at, seconds, source) VALUES ($1, now() + make_interval(secs => $2), $2, 'timer') \
             ON CONFLICT (user_id) DO UPDATE SET fire_at = EXCLUDED.fire_at, seconds = EXCLUDED.seconds, source = 'timer', armed_at = now()",
        )
        .bind(&user_id)
        .bind(input.seconds as i32)
        .execute(&state.pool)
        .await
    };
    if let Err(error) = result {
        return db_error(error);
    }
    match cancel_after_state(&state.pool, &user_id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => db_error(error),
    }
}

// ---------------------------------------------------------------------------
// API key limits
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct LimitsPatch {
    limits: Option<Value>,
}

/// Replaces the caps of one of the caller's keys. Only a Bearer session (or an unrestricted
/// key) may loosen caps; a restricted key can only tighten.
pub(crate) async fn patch_api_key_limits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(key_id): Path<Uuid>,
    Json(input): Json<LimitsPatch>,
) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let limits = match parse_limits_input(input.limits.as_ref()) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if principal.method == AuthMethod::ApiKey {
        let caller = match key_context(&principal) {
            Ok(value) => value,
            Err(response) => return response,
        };
        if !limits.is_within(&caller.limits) {
            return error_response(StatusCode::FORBIDDEN, "PERMISSION_DENIED", "an api key cannot set limits wider than its own");
        }
    }
    let limits_json = if limits.is_unrestricted() { None } else { Some(limits.to_json()) };
    let updated = sqlx::query(
        "UPDATE auth.api_keys k SET limits=$3::jsonb FROM auth.users u \
         WHERE k.key_id=$1 AND k.subject_id=u.subject_id AND u.user_id=$2 AND k.revoked_at IS NULL RETURNING k.key_id",
    )
    .bind(key_id)
    .bind(&principal.user_id)
    .bind(&limits_json)
    .fetch_optional(&state.pool)
    .await;
    match updated {
        Ok(Some(_)) => {
            state.auth.update_api_key_limits(&key_id.to_string(), limits_json.unwrap_or_default());
            Json(json!({"key_id": key_id, "limits": limits})).into_response()
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "api key not found"),
        Err(error) => db_error(error),
    }
}

// ---------------------------------------------------------------------------
// Market history: trades, candles, statistics
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct TradesQuery {
    from_ts: Option<String>,
    to_ts: Option<String>,
    limit: Option<i64>,
}

fn parse_ts(value: Option<&str>, name: &str) -> Result<Option<DateTime<Utc>>, Response> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(raw) => {
            if let Ok(seconds) = raw.parse::<i64>() {
                return DateTime::<Utc>::from_timestamp(seconds, 0)
                    .map(Some)
                    .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("invalid {name}")));
            }
            DateTime::parse_from_rfc3339(raw)
                .map(|value| Some(value.with_timezone(&Utc)))
                .map_err(|_| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("{name} must be RFC 3339 or unix seconds")))
        }
    }
}

/// Public trades for a market by time, newest first. Counterparties are never included.
pub(crate) async fn list_market_trades(
    State(state): State<AppState>,
    Path(ticker): Path<String>,
    Query(query): Query<TradesQuery>,
) -> Response {
    let from = match parse_ts(query.from_ts.as_deref(), "from_ts") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let to = match parse_ts(query.to_ts.as_deref(), "to_ts") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let limit = query.limit.unwrap_or(100).clamp(1, 1000);
    let rows = sqlx::query(
        "SELECT fill_id, global_seq, contract_seq, price_ticks, count, aggressor_side, created_at FROM orders.fills \
         WHERE ticker=$1 AND ($2::timestamptz IS NULL OR created_at >= $2) AND ($3::timestamptz IS NULL OR created_at < $3) \
         ORDER BY global_seq DESC LIMIT $4",
    )
    .bind(&ticker)
    .bind(from)
    .bind(to)
    .bind(limit)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => Json(json!({
            "ticker": ticker,
            "trades": rows.iter().map(|row| json!({
                "trade_id": row.get::<String, _>("fill_id"),
                "global_seq": row.get::<i64, _>("global_seq"),
                "contract_seq": row.get::<i64, _>("contract_seq"),
                "price_ticks": row.get::<i64, _>("price_ticks"),
                "count": row.get::<i64, _>("count"),
                "aggressor_side": row.get::<i32, _>("aggressor_side"),
                "ts": row.get::<DateTime<Utc>, _>("created_at"),
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(error) => db_error(error),
    }
}

/// Supported candle intervals and their length in seconds.
pub(crate) fn interval_seconds(interval: &str) -> Option<i64> {
    Some(match interval {
        "1m" => 60,
        "5m" => 300,
        "15m" => 900,
        "1h" => 3_600,
        "4h" => 14_400,
        "1d" => 86_400,
        _ => return None,
    })
}

#[derive(Debug, Deserialize)]
pub(crate) struct CandlesQuery {
    interval: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
}

/// OHLCV candles aggregated from fills. Buckets without trades are omitted.
pub(crate) async fn list_candles(
    State(state): State<AppState>,
    Path(ticker): Path<String>,
    Query(query): Query<CandlesQuery>,
) -> Response {
    let interval = query.interval.as_deref().unwrap_or("1h");
    let Some(seconds) = interval_seconds(interval) else {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "interval must be one of 1m, 5m, 15m, 1h, 4h, 1d");
    };
    let limit = query.limit.unwrap_or(500).clamp(1, MAX_CANDLES);
    let to = match parse_ts(query.to.as_deref(), "to") {
        Ok(value) => value.unwrap_or_else(Utc::now),
        Err(response) => return response,
    };
    let from = match parse_ts(query.from.as_deref(), "from") {
        Ok(Some(value)) => value,
        Ok(None) => to - chrono::Duration::seconds(seconds * limit),
        Err(response) => return response,
    };
    if from >= to {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "from must be before to");
    }
    let rows = sqlx::query(
        "SELECT bucket, \
                (array_agg(price_ticks ORDER BY global_seq ASC))[1] AS open, \
                MAX(price_ticks) AS high, MIN(price_ticks) AS low, \
                (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS close, \
                SUM(count)::bigint AS volume, COUNT(*)::bigint AS trades, \
                (SUM(price_ticks::numeric * count) / NULLIF(SUM(count),0))::bigint AS vwap \
         FROM (SELECT date_bin(make_interval(secs => $2), created_at, TIMESTAMPTZ '1970-01-01') AS bucket, price_ticks, count, global_seq \
               FROM orders.fills WHERE ticker=$1 AND created_at >= $3 AND created_at < $4) f \
         GROUP BY bucket ORDER BY bucket DESC LIMIT $5",
    )
    .bind(&ticker)
    .bind(seconds as f64)
    .bind(from)
    .bind(to)
    .bind(limit)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            let mut candles: Vec<Value> = rows
                .iter()
                .map(|row| json!({
                    "ts": row.get::<DateTime<Utc>, _>("bucket"),
                    "open": row.get::<i64, _>("open"),
                    "high": row.get::<i64, _>("high"),
                    "low": row.get::<i64, _>("low"),
                    "close": row.get::<i64, _>("close"),
                    "volume": row.get::<i64, _>("volume"),
                    "trades": row.get::<i64, _>("trades"),
                    "vwap": row.get::<Option<i64>, _>("vwap"),
                }))
                .collect();
            candles.reverse();
            Json(json!({"ticker": ticker, "interval": interval, "interval_seconds": seconds, "price_unit": "ticks", "candles": candles})).into_response()
        }
        Err(error) => db_error(error),
    }
}

const STATS_SQL: &str = "SELECT ticker, \
    (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS last_price, \
    MAX(created_at) AS last_trade_ts, \
    (array_agg(price_ticks ORDER BY global_seq ASC) FILTER (WHERE created_at > now() - interval '24 hours'))[1] AS open_24h, \
    COALESCE(SUM(count) FILTER (WHERE created_at > now() - interval '24 hours'),0)::bigint AS volume_24h, \
    COUNT(*) FILTER (WHERE created_at > now() - interval '24 hours')::bigint AS trades_24h, \
    MAX(price_ticks) FILTER (WHERE created_at > now() - interval '24 hours') AS high_24h, \
    MIN(price_ticks) FILTER (WHERE created_at > now() - interval '24 hours') AS low_24h, \
    SUM(count)::bigint AS volume_total \
  FROM orders.fills WHERE ticker = ANY($1) GROUP BY ticker";

fn stats_row_json(row: &sqlx::postgres::PgRow) -> Value {
    let last: Option<i64> = row.get("last_price");
    let open: Option<i64> = row.get("open_24h");
    json!({
        "ticker": row.get::<String, _>("ticker"),
        "last_price_ticks": last,
        "last_trade_ts": row.get::<Option<DateTime<Utc>>, _>("last_trade_ts"),
        "price_change_24h_ticks": match (last, open) { (Some(l), Some(o)) => Some(l - o), _ => None },
        "volume_24h": row.get::<i64, _>("volume_24h"),
        "trades_24h": row.get::<i64, _>("trades_24h"),
        "high_24h_ticks": row.get::<Option<i64>, _>("high_24h"),
        "low_24h_ticks": row.get::<Option<i64>, _>("low_24h"),
        "volume_total": row.get::<i64, _>("volume_total"),
    })
}

fn empty_stats(ticker: &str) -> Value {
    json!({"ticker": ticker, "last_price_ticks": null, "last_trade_ts": null, "price_change_24h_ticks": null, "volume_24h": 0, "trades_24h": 0, "high_24h_ticks": null, "low_24h_ticks": null, "volume_total": 0})
}

/// Statistics for one market, with live best bid/ask and open interest.
pub(crate) async fn market_stats_one(State(state): State<AppState>, Path(ticker): Path<String>) -> Response {
    let rows = match sqlx::query(STATS_SQL).bind(vec![ticker.clone()]).fetch_all(&state.pool).await {
        Ok(rows) => rows,
        Err(error) => return db_error(error),
    };
    let mut value = rows.first().map(stats_row_json).unwrap_or_else(|| empty_stats(&ticker));
    if let Ok(snapshot) = state.me.get_book_snapshot(ticker.clone(), 1).await {
        let book = book_snapshot_json(&snapshot);
        value["best_bid"] = book["bids"].get(0).cloned().unwrap_or(Value::Null);
        value["best_ask"] = book["asks"].get(0).cloned().unwrap_or(Value::Null);
    }
    if let Ok(oi) = rpc(state.positions.clone().get_open_interest(GetOpenInterestRequest { ticker: ticker.clone() })).await {
        value["open_interest"] = json!(oi.total_open_long);
    }
    Json(value).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct StatsQuery {
    tickers: Option<String>,
}

/// Statistics for many markets in one call: `?tickers=a,b,c` (max 200), or every OPEN market.
pub(crate) async fn market_stats_many(State(state): State<AppState>, Query(query): Query<StatsQuery>) -> Response {
    let tickers: Vec<String> = match query.tickers.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        Some(list) => list.split(',').map(|value| value.trim().to_owned()).filter(|value| !value.is_empty()).take(200).collect(),
        None => match sqlx::query_scalar::<_, String>("SELECT ticker FROM refdata.contracts WHERE state='OPEN' ORDER BY ticker LIMIT 500")
            .fetch_all(&state.pool)
            .await
        {
            Ok(values) => values,
            Err(error) => return db_error(error),
        },
    };
    let rows = match sqlx::query(STATS_SQL).bind(&tickers).fetch_all(&state.pool).await {
        Ok(rows) => rows,
        Err(error) => return db_error(error),
    };
    let mut by_ticker: std::collections::HashMap<String, Value> =
        rows.iter().map(|row| (row.get::<String, _>("ticker"), stats_row_json(row))).collect();
    let stats: Vec<Value> = tickers.iter().map(|ticker| by_ticker.remove(ticker).unwrap_or_else(|| empty_stats(ticker))).collect();
    Json(json!({"count": stats.len(), "stats": stats})).into_response()
}

// ---------------------------------------------------------------------------
// Account settlements
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct SettlementsQuery {
    ticker: Option<String>,
    limit: Option<i64>,
}

/// The caller's settlement payouts, newest first.
pub(crate) async fn list_account_settlements(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SettlementsQuery>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let rows = sqlx::query(
        "SELECT p.ticker, s.event_ticker, s.numeric_value, s.categorical_value, s.winner_payout_per_contract_micro_usdc, \
                p.position_qty, p.payout_micro_usdc, p.status, p.posted_at \
         FROM settlement.settlement_payouts p JOIN settlement.settlements s ON s.ticker = p.ticker \
         WHERE p.user_id=$1 AND ($2::text IS NULL OR p.ticker=$2) ORDER BY p.id DESC LIMIT $3",
    )
    .bind(&user_id)
    .bind(query.ticker.as_deref().map(str::trim).filter(|value| !value.is_empty()))
    .bind(query.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => Json(json!({
            "settlements": rows.iter().map(|row| json!({
                "ticker": row.get::<String, _>("ticker"),
                "event_ticker": row.get::<String, _>("event_ticker"),
                "outcome_numeric_value": row.get::<Option<i64>, _>("numeric_value"),
                "outcome_categorical_value": row.get::<Option<String>, _>("categorical_value"),
                "winner_payout_per_contract_micro_usdc": row.get::<i64, _>("winner_payout_per_contract_micro_usdc"),
                "position_qty": row.get::<i64, _>("position_qty"),
                "payout_micro_usdc": row.get::<i64, _>("payout_micro_usdc"),
                "status": row.get::<String, _>("status"),
                "posted_at": row.get::<Option<DateTime<Utc>>, _>("posted_at"),
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(error) => db_error(error),
    }
}

// ---------------------------------------------------------------------------
// Batch reads: several order books in one call
// ---------------------------------------------------------------------------

pub(crate) const MAX_BATCH_BOOKS: usize = 20;

#[derive(Debug, Deserialize)]
pub(crate) struct OrderbooksQuery {
    tickers: Option<String>,
    depth: Option<i32>,
}

/// Splits `a,b,c` into unique, trimmed tickers, keeping the caller's order.
pub(crate) fn parse_ticker_list(raw: Option<&str>, max: usize) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw.unwrap_or_default().split(',') {
        let ticker = item.trim();
        if !ticker.is_empty() && !out.iter().any(|seen| seen == ticker) {
            out.push(ticker.to_owned());
        }
    }
    if out.is_empty() {
        return Err("tickers is required, e.g. tickers=SX-A,SX-B".to_owned());
    }
    if out.len() > max {
        return Err(format!("at most {max} tickers per request"));
    }
    Ok(out)
}

/// `GET /v1/orderbooks?tickers=a,b,c&depth=10` — the same body as the single-market route for
/// each ticker, fetched concurrently. A ticker that fails is reported in `errors`.
pub(crate) async fn list_orderbooks(State(state): State<AppState>, Query(query): Query<OrderbooksQuery>) -> Response {
    let tickers = match parse_ticker_list(query.tickers.as_deref(), MAX_BATCH_BOOKS) {
        Ok(value) => value,
        Err(message) => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message),
    };
    let depth = query.depth.unwrap_or(10).clamp(1, 100);
    let mut tasks = JoinSet::new();
    for (index, ticker) in tickers.iter().cloned().enumerate() {
        let state = state.clone();
        tasks.spawn(async move {
            let binary = rpc(state.refdata.clone().get_contract(GetContractRequest { ticker: ticker.clone() }))
                .await
                .map(|contract| contract.kind == ContractKind::Binary as i32);
            let result = match binary {
                Err(status) if status.code() == Code::NotFound => Err("NOT_FOUND".to_owned()),
                other => match state.me.get_book_snapshot(ticker.clone(), depth).await {
                    Ok(snapshot) => {
                        let mut body = book_snapshot_json(&snapshot);
                        if other.unwrap_or(false) {
                            add_outcome_books(&mut body, &snapshot);
                        }
                        Ok(body)
                    }
                    Err(_) => Err("BOOK_UNAVAILABLE".to_owned()),
                },
            };
            (index, ticker, result)
        });
    }
    let mut books: Vec<(usize, Value)> = Vec::new();
    let mut errors: Vec<(usize, Value)> = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, ticker, result)) = joined {
            match result {
                Ok(body) => books.push((index, body)),
                Err(code) => errors.push((index, json!({"ticker": ticker, "code": code}))),
            }
        }
    }
    books.sort_by_key(|(index, _)| *index);
    errors.sort_by_key(|(index, _)| *index);
    Json(json!({
        "count": books.len(),
        "orderbooks": books.into_iter().map(|(_, body)| body).collect::<Vec<_>>(),
        "errors": errors.into_iter().map(|(_, body)| body).collect::<Vec<_>>(),
    }))
    .into_response()
}

// ---------------------------------------------------------------------------
// Account activity feed
// ---------------------------------------------------------------------------

pub(crate) const ACTIVITY_TYPES: [&str; 4] = ["fill", "order", "settlement", "cash"];

#[derive(Debug, Deserialize)]
pub(crate) struct ActivityQuery {
    types: Option<String>,
    from: Option<String>,
    to: Option<String>,
    ticker: Option<String>,
    limit: Option<i64>,
}

/// Parses `types=fill,order`; empty means every type. Unknown names are an error.
pub(crate) fn parse_activity_types(raw: Option<&str>) -> Result<Vec<String>, String> {
    let requested: Vec<String> = raw
        .unwrap_or_default()
        .split(',')
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect();
    if requested.is_empty() {
        return Ok(ACTIVITY_TYPES.iter().map(|value| value.to_string()).collect());
    }
    for value in &requested {
        if !ACTIVITY_TYPES.contains(&value.as_str()) {
            return Err(format!("unknown activity type '{value}'; use {}", ACTIVITY_TYPES.join(", ")));
        }
    }
    Ok(requested)
}

/// One time-ordered feed of everything that happened on the account: fills, order updates,
/// settlement payouts and cash movements. Each source is read newest-first with the same time
/// window and limit, then merged, so the query stays bounded for very active accounts.
///
/// Page backwards by passing the returned `next_to` as `to`.
pub(crate) async fn list_account_activity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let types = match parse_activity_types(query.types.as_deref()) {
        Ok(value) => value,
        Err(message) => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message),
    };
    let from = match parse_ts(query.from.as_deref(), "from") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let to = match parse_ts(query.to.as_deref(), "to") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let ticker = query.ticker.as_deref().map(str::trim).filter(|value| !value.is_empty());
    let rows = sqlx::query(
        "SELECT ts, kind, ref_id, ticker, data FROM ( \
           (SELECT f.created_at AS ts, 'fill'::text AS kind, f.fill_id AS ref_id, f.ticker AS ticker, \
                   jsonb_build_object( \
                     'role', CASE WHEN f.taker_user_id=$1 THEN 'taker' ELSE 'maker' END, \
                     'order_id', CASE WHEN f.taker_user_id=$1 THEN f.taker_order_id ELSE f.maker_order_id END, \
                     'side', CASE WHEN f.taker_user_id=$1 THEN f.taker_side ELSE f.maker_side END, \
                     'action', CASE WHEN f.taker_user_id=$1 THEN f.taker_action ELSE f.maker_action END, \
                     'price_ticks', f.price_ticks, 'count', f.count, \
                     'fee_micro_usdc', CASE WHEN f.taker_user_id=$1 THEN f.taker_fee_micro_usdc ELSE f.maker_fee_micro_usdc END, \
                     'global_seq', f.global_seq) AS data \
              FROM orders.fills f \
             WHERE (f.taker_user_id=$1 OR f.maker_user_id=$1) AND 'fill' = ANY($4) \
               AND ($2::timestamptz IS NULL OR f.created_at >= $2) AND ($3::timestamptz IS NULL OR f.created_at < $3) \
               AND ($6::text IS NULL OR f.ticker=$6) \
             ORDER BY f.created_at DESC LIMIT $5) \
           UNION ALL \
           (SELECT o.updated_at, 'order', o.order_id, o.ticker, \
                   jsonb_build_object('status', o.status, 'client_order_id', o.client_order_id, 'side', o.side, 'action', o.action, \
                     'price_ticks', o.price_ticks, 'count', o.count, 'filled_count', o.filled_count, \
                     'cancelled_count', o.cancelled_count, 'expired_count', o.expired_count, \
                     'reject_code', COALESCE(o.reject_code, ''), 'created_at', o.created_at) \
              FROM orders.orders o \
             WHERE o.user_id=$1 AND 'order' = ANY($4) \
               AND ($2::timestamptz IS NULL OR o.updated_at >= $2) AND ($3::timestamptz IS NULL OR o.updated_at < $3) \
               AND ($6::text IS NULL OR o.ticker=$6) \
             ORDER BY o.updated_at DESC LIMIT $5) \
           UNION ALL \
           (SELECT p.posted_at, 'settlement', p.id::text, p.ticker, \
                   jsonb_build_object('position_qty', p.position_qty, 'payout_micro_usdc', p.payout_micro_usdc, 'status', p.status) \
              FROM settlement.settlement_payouts p \
             WHERE p.user_id=$1 AND p.posted_at IS NOT NULL AND 'settlement' = ANY($4) \
               AND ($2::timestamptz IS NULL OR p.posted_at >= $2) AND ($3::timestamptz IS NULL OR p.posted_at < $3) \
               AND ($6::text IS NULL OR p.ticker=$6) \
             ORDER BY p.posted_at DESC LIMIT $5) \
           UNION ALL \
           (SELECT e.posted_at, 'cash', e.entry_id::text, NULL::text, \
                   jsonb_build_object('reason_code', t.reason_code, 'direction', e.direction::text, \
                     'amount_micro_usdc', e.amount_micro_usdc, 'running_balance_micro_usdc', e.running_balance_micro_usdc, \
                     'memo', COALESCE(e.memo, '')) \
              FROM ledger.accounts a \
              CROSS JOIN LATERAL ( \
                SELECT x.* FROM ledger.entries x \
                 WHERE x.account_id = a.account_id \
                   AND ($2::timestamptz IS NULL OR x.posted_at >= $2) AND ($3::timestamptz IS NULL OR x.posted_at < $3) \
                 ORDER BY x.entry_id DESC LIMIT $5) e \
              JOIN ledger.transactions t ON t.tx_id = e.tx_id \
             WHERE a.user_id=$1 AND a.account_code LIKE '%:CASH' AND 'cash' = ANY($4) AND $6::text IS NULL \
             ORDER BY e.entry_id DESC LIMIT $5) \
         ) activity ORDER BY ts DESC, kind, ref_id LIMIT $5",
    )
    .bind(&user_id)
    .bind(from)
    .bind(to)
    .bind(&types)
    .bind(limit)
    .bind(ticker)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .iter()
                .map(|row| activity_item(
                    row.get::<DateTime<Utc>, _>("ts"),
                    &row.get::<String, _>("kind"),
                    &row.get::<String, _>("ref_id"),
                    row.get::<Option<String>, _>("ticker"),
                    row.get::<Value, _>("data"),
                ))
                .collect();
            // A full page means there may be more; the oldest timestamp is the next `to`.
            let next_to = if items.len() as i64 == limit { rows.last().map(|row| row.get::<DateTime<Utc>, _>("ts")) } else { None };
            Json(json!({"count": items.len(), "types": types, "activity": items, "next_to": next_to})).into_response()
        }
        Err(error) => db_error(error),
    }
}

/// Flattens one activity row: common fields first, then the type-specific ones.
pub(crate) fn activity_item(ts: DateTime<Utc>, kind: &str, ref_id: &str, ticker: Option<String>, data: Value) -> Value {
    let mut item = json!({"type": kind, "id": ref_id, "ts": ts, "ticker": ticker});
    if let (Some(target), Value::Object(fields)) = (item.as_object_mut(), data) {
        for (key, value) in fields {
            target.entry(key).or_insert(value);
        }
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_validation() {
        assert!(validate_batch(0, &[]).is_err());
        assert!(validate_batch(2, &["a", "b"]).is_ok());
        assert!(validate_batch(2, &["a", "a"]).unwrap_err().contains("duplicate"));
        assert!(validate_batch(1, &[" "]).unwrap_err().contains("client_order_id"));
        let many: Vec<String> = (0..=MAX_BATCH_ORDERS).map(|i| format!("c{i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(validate_batch(refs.len(), &refs).unwrap_err().contains("at most"));
    }

    #[test]
    fn ticker_lists_are_deduplicated_and_bounded() {
        assert_eq!(parse_ticker_list(Some(" SX-A, SX-B ,SX-A,,"), 20).unwrap(), vec!["SX-A", "SX-B"]);
        assert!(parse_ticker_list(None, 20).is_err());
        assert!(parse_ticker_list(Some(" , "), 20).is_err());
        assert!(parse_ticker_list(Some("a,b,c"), 2).unwrap_err().contains("at most 2"));
    }

    #[test]
    fn activity_types_default_to_all_and_reject_unknown() {
        assert_eq!(parse_activity_types(None).unwrap(), vec!["fill", "order", "settlement", "cash"]);
        assert_eq!(parse_activity_types(Some("Fill, cash")).unwrap(), vec!["fill", "cash"]);
        assert!(parse_activity_types(Some("fill,trades")).unwrap_err().contains("trades"));
    }

    #[test]
    fn activity_item_keeps_common_fields_ahead_of_data() {
        let ts = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
        let item = activity_item(ts, "fill", "fill_1", Some("SX-A".into()), json!({"price_ticks": 51, "count": 10, "type": "spoofed", "id": "x"}));
        assert_eq!(item["type"], "fill", "a data field can never overwrite the item type");
        assert_eq!(item["id"], "fill_1");
        assert_eq!(item["ticker"], "SX-A");
        assert_eq!(item["price_ticks"], 51);
        let cash = activity_item(ts, "cash", "9", None, json!({"reason_code": "DEMO_DEPOSIT", "amount_micro_usdc": 5}));
        assert!(cash["ticker"].is_null());
        assert_eq!(cash["reason_code"], "DEMO_DEPOSIT");
    }

    #[test]
    fn replacement_inherits_expiry_and_stp() {
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        assert_eq!(inherited_expiry(None, now), Ok(None), "an order without expiry stays without");
        assert_eq!(inherited_expiry(Some(&Timestamp { seconds: 0, nanos: 0 }), now), Ok(None));
        let later = Timestamp { seconds: 1_800_003_600, nanos: 0 };
        assert_eq!(inherited_expiry(Some(&later), now), Ok(Some("2027-01-15T09:00:00.000Z".to_owned())), "the same instant is carried over");
        let passed = Timestamp { seconds: 1_799_999_999, nanos: 0 };
        assert!(inherited_expiry(Some(&passed), now).is_err(), "an expired order is not cancelled for a replacement that cannot exist");
        let imminent = Timestamp { seconds: 1_800_000_001, nanos: 0 };
        assert!(inherited_expiry(Some(&imminent), now).is_err(), "nor one about to expire");
        assert_eq!(stp_name(SelfTradePreventionType::Maker as i32), "MAKER");
        assert_eq!(stp_name(SelfTradePreventionType::TakerAtCross as i32), "TAKER_AT_CROSS");
        assert_eq!(stp_name(0), "UNSPECIFIED");
        // Round trip through the gateway's own parser.
        assert_eq!(stp_value(stp_name(SelfTradePreventionType::Maker as i32)), SelfTradePreventionType::Maker as i32);
    }

    #[test]
    fn exchange_refusal_is_503_with_code_and_retry_after() {
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let mut state = ExchangeNow { mode: ExchangeMode::CancelOnly, message: "engine upgrade".into(), ..Default::default() };
        assert!(state.mode.check(ExchangeOp::Cancel).is_ok());
        let response = exchange_refusal(state.mode.check(ExchangeOp::NewOrder).unwrap_err(), &state, now);
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().get(header::RETRY_AFTER).is_none(), "no window, no promise of when");
        state.mode = ExchangeMode::Closed;
        state.in_maintenance = true;
        state.maintenance_ends_at = Some(now + chrono::Duration::seconds(90));
        let response = exchange_refusal("EXCHANGE_CLOSED", &state, now);
        assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "90");
        let status = exchange_status_json(&state);
        assert_eq!(status["mode"], "CLOSED");
        assert_eq!(status["trading_active"], false);
        assert_eq!(status["cancels_allowed"], false);
        assert_eq!(exchange_status_json(&ExchangeNow::default())["new_orders_allowed"], true);
    }

    #[test]
    fn batches_without_a_rate_handle_are_not_charged() {
        assert!(charge_batch(None, 20).is_ok(), "internal callers are exempt from the limiter");
    }

    #[test]
    fn candle_intervals() {
        assert_eq!(interval_seconds("1m"), Some(60));
        assert_eq!(interval_seconds("4h"), Some(14_400));
        assert_eq!(interval_seconds("1d"), Some(86_400));
        assert_eq!(interval_seconds("2h"), None);
        assert_eq!(interval_seconds(""), None);
    }

    #[test]
    fn closing_order_sells_the_side_held() {
        assert_eq!(closing_order(true, 10, None), Some(("YES", 10)));
        assert_eq!(closing_order(true, -4, None), Some(("NO", 4)));
        assert_eq!(closing_order(false, 3, Some(2)), Some(("LONG", 2)));
        assert_eq!(closing_order(false, -3, Some(9)), Some(("SHORT", 3)), "never closes more than is held");
        assert_eq!(closing_order(true, 0, None), None);
    }

    #[test]
    fn client_ip_prefers_forwarded_for_first_hop() {
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(&headers), None);
        headers.insert("x-real-ip", "198.51.100.9".parse().unwrap());
        assert_eq!(client_ip(&headers).as_deref(), Some("198.51.100.9"));
        headers.insert("x-forwarded-for", "203.0.113.7, 10.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&headers).as_deref(), Some("203.0.113.7"));
    }

    #[test]
    fn limits_input_parsing() {
        assert!(parse_limits_input(None).unwrap().is_unrestricted());
        assert!(parse_limits_input(Some(&Value::Null)).unwrap().is_unrestricted());
        let limits = parse_limits_input(Some(&json!({"max_order_count": 5, "read_only": false}))).unwrap();
        assert_eq!(limits.max_order_count, Some(5));
        assert!(parse_limits_input(Some(&json!({"max_order_count": -1}))).is_err());
        assert!(parse_limits_input(Some(&json!({"unknown": 1}))).is_err());
    }

    #[test]
    fn fee_schedule_json_reports_launch_values() {
        let value = fees_json(&FeeSchedule::from_constants());
        assert_eq!(value["taker_fee_bps"], 0);
        assert_eq!(value["example"]["taker_fee_micro_usdc"], 0);
        let later = fees_json(&FeeSchedule { taker_fee_bps: 50, maker_fee_bps: 0, maker_incentive_bps: 20 });
        assert_eq!(later["example"]["taker_fee_micro_usdc"], 25_500);
        assert_eq!(later["example"]["maker_incentive_micro_usdc"], 10_200);
    }
}

/// `<prefix><key>` for replacement orders, without doubling the prefix when the
/// caller's idempotency key already starts with it (the MCP server's does), and
/// capped at 100 characters of key like before.
fn prefixed_client_id(prefix: &str, key: &str) -> String {
    let key = key.strip_prefix(prefix).unwrap_or(key);
    format!("{prefix}{}", key.chars().take(100).collect::<String>())
}

#[cfg(test)]
mod prefixed_client_id_tests {
    use super::prefixed_client_id;

    #[test]
    fn does_not_double_the_prefix() {
        assert_eq!(prefixed_client_id("amend-", "amend-abc"), "amend-abc");
        assert_eq!(prefixed_client_id("amend-", "abc"), "amend-abc");
        assert_eq!(prefixed_client_id("close-", "close-x"), "close-x");
    }
}
