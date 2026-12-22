#![allow(clippy::result_large_err)]

mod exchange_ctl;
mod incentives;
mod posting;

use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use chrono::{DateTime, Utc};
use prost_types::Timestamp;
use sarvex_contracts::sarvex::v1::{
    ledger_client::LedgerClient,
    order_router_server::{OrderRouter, OrderRouterServer},
    ref_data_client::RefDataClient,
    risk_client::RiskClient,
    AddBookRequest, AmendOrderRequest, AmendOrderResponse, ApplyFillRequest, CancelOrderRequest,
    CancelOrderResponse, Contract, ContractKind, Fill, FillRecord, GetOrderRequest,
    ListFillsRequest, ReleaseOrderRequest, ReserveOrderRequest,
    ListFillsResponse, ListOrdersRequest, ListOrdersResponse, Order, OrderStatus,
    SubmitOrderRequest, SubmitOrderResponse,
};
use sarvex_db::connect;
use sarvex_events::{execution_fills_subject, EventPublisher};
use sarvex_me_client::{book_price, flags_for, leg_price, MeCoreClient};
use sqlx::{postgres::PgPool, QueryBuilder, Row};
use std::{env, net::SocketAddr, time::Duration};
use tonic::{
    transport::{Channel, Endpoint, Server},
    Request, Response, Status,
};
use uuid::Uuid;

#[derive(Clone)]
struct OrderRouterService {
    pool: PgPool,
    refdata: RefDataClient<Channel>,
    risk: RiskClient<Channel>,
    ledger: LedgerClient<Channel>,
    me: MeCoreClient,
    /// `PORTFOLIO_MARGIN_ENABLED`: route PORTFOLIO events through risk-svc margin
    /// instead of per-order holds. Off, the router never reads the margin columns, so
    /// it is safe to deploy before migration 000016.
    portfolio_enabled: bool,
    /// Exchange mode in force, refreshed every second (see `exchange_ctl`).
    exchange: exchange_ctl::SharedExchange,
    /// Users with an armed dead man's switch, refreshed every second.
    armed: exchange_ctl::ArmedUsers,
}

#[derive(Clone)]
struct HealthState {
    pool: PgPool,
}

/// Columns the posting worker (and the fee integration test) reads for one fill.
const FILL_POSTING_SELECT: &str = "SELECT f.fill_id, f.ticker, f.global_seq, f.maker_hold_id, f.taker_hold_id, f.maker_side, f.maker_action, f.taker_side, f.taker_action, f.price_ticks, f.count, f.maker_order_id, f.taker_order_id, f.maker_user_id, f.taker_user_id, f.maker_fee_micro_usdc, f.taker_fee_micro_usdc, om.opening_qty_reserved AS maker_opening_qty, om.closing_qty_reserved AS maker_closing_qty, ot.opening_qty_reserved AS taker_opening_qty, ot.closing_qty_reserved AS taker_closing_qty FROM orders.fill_posting_outbox o JOIN orders.fills f ON f.fill_id=o.fill_id JOIN orders.orders om ON om.order_id=f.maker_order_id JOIN orders.orders ot ON ot.order_id=f.taker_order_id";
const ORDER_SELECT: &str = "SELECT order_id, client_order_id, user_id, ticker, side, action, price_ticks, count, filled_count, cancelled_count, expired_count, tif, post_only, reduce_only, stp, status, reject_code, hold_id, hold_amount_micro_usdc, avg_fill_price_ticks, created_at, updated_at, expires_at FROM orders.orders";
const PENDING_RECONCILE_AFTER_SECS: i64 = 60;
const PENDING_HARD_TIMEOUT_SECS: i64 = 3600;
const PENDING_RECONCILE_BATCH: i64 = 100;

#[tokio::main]
async fn main() -> Result<()> {
    sarvex_runtime::init_tracing("order-router");
    let pool = connect().await?;
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .context("order-router database readiness check failed")?;
    let refdata = RefDataClient::new(grpc_channel("REFDATA_ADDR", "http://127.0.0.1:50051")?);
    let risk = RiskClient::new(grpc_channel("RISK_ADDR", "http://127.0.0.1:50053")?);
    let ledger = LedgerClient::new(grpc_channel("LEDGER_ADDR", "http://127.0.0.1:50052")?);
    // One-off repair: `order-router backfill-close-proceeds [--apply]`.
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("backfill-close-proceeds") {
        let apply = args.iter().any(|arg| arg == "--apply");
        // `--exclude TICKER` (repeatable) leaves that market's legs unpaid.
        let exclude: Vec<String> = args.windows(2).filter(|w| w[0] == "--exclude").map(|w| w[1].clone()).collect();
        let report = posting::backfill_close_proceeds(&pool, &ledger, apply, &exclude)
            .await
            .map_err(|status| anyhow::anyhow!(status.to_string()))?;
        posting::print_report(&report, apply);
        return Ok(());
    }
    // Exchange mode: `order-router exchange-mode show|open|cancel-only|closed|maintenance|clear-maintenance`.
    if args.get(1).map(String::as_str) == Some("exchange-mode") {
        return exchange_ctl::run_command(&pool, &args[2..]).await.map_err(|message| anyhow::anyhow!(message));
    }
    // Daily maker incentive: `order-router pay-maker-incentives [YYYY-MM-DD|yesterday] [--apply] [--force]`.
    if args.get(1).map(String::as_str) == Some("pay-maker-incentives") {
        let apply = args.iter().any(|arg| arg == "--apply");
        let force = args.iter().any(|arg| arg == "--force");
        let date = incentives::resolve_date(args.get(2).map(String::as_str), Utc::now().date_naive(), force)
            .map_err(|message| anyhow::anyhow!(message))?;
        let pending = incentives::unposted_fills(&pool, date)
            .await
            .map_err(|status| anyhow::anyhow!(status.to_string()))?;
        if pending > 0 && !force {
            anyhow::bail!("{pending} fill(s) of {date} are not posted yet; run again once the posting worker has caught up (or pass --force)");
        }
        let report = incentives::pay_maker_incentives(&pool, &ledger, date, apply)
            .await
            .map_err(|status| anyhow::anyhow!(status.to_string()))?;
        incentives::print_report(&report);
        if report.failed() > 0 {
            anyhow::bail!("{} maker(s) could not be paid; they stay unpaid and the next run retries them", report.failed());
        }
        return Ok(());
    }
    let me_addr = env::var("ME_CORE_ADDR").unwrap_or_else(|_| "http://127.0.0.1:50054".to_owned());
    let timeout_ms = env::var("ME_CORE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(100);
    let me = MeCoreClient::connect_lazy(me_addr, Duration::from_millis(timeout_ms))?;
    let grpc_addr: SocketAddr = format!(
        "0.0.0.0:{}",
        env::var("GRPC_PORT").unwrap_or_else(|_| "50055".to_owned())
    )
    .parse()?;
    let http_addr: SocketAddr = format!(
        "0.0.0.0:{}",
        env::var("HTTP_PORT").unwrap_or_else(|_| "8085".to_owned())
    )
    .parse()?;
    let portfolio_enabled = env::var("PORTFOLIO_MARGIN_ENABLED")
        .map(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes"))
        .unwrap_or(false);
    // Start from the mode in force; before migration 000026 the table is absent and the
    // router behaves as it always did (OPEN).
    let exchange: exchange_ctl::SharedExchange = std::sync::Arc::new(std::sync::RwLock::new(match exchange_ctl::load(&pool).await {
        Ok(state) => state,
        Err(error) => {
            tracing::warn!(%error, "exchange mode not readable at start; assuming OPEN");
            Default::default()
        }
    }));
    let service = OrderRouterService {
        pool: pool.clone(),
        refdata,
        risk,
        ledger,
        me,
        portfolio_enabled,
        exchange: exchange.clone(),
        armed: Default::default(),
    };
    tokio::spawn(exchange_ctl::run_watcher(pool.clone(), exchange));
    tokio::spawn(exchange_ctl::run_cancel_after_sweeper(service.clone()));
    tokio::spawn(run_fill_posting_worker(
        pool.clone(),
        service.ledger.clone(),
        service.refdata.clone(),
        service.risk.clone(),
        portfolio_enabled,
    ));
    if portfolio_enabled {
        tokio::spawn(run_margin_release_worker(
            pool.clone(),
            service.risk.clone(),
        ));
    }
    tokio::spawn(run_pending_order_reconciler(service.clone()));
    tokio::spawn(run_order_expiry_sweeper(service.clone()));
    // Optional: pay yesterday's maker incentives automatically (same job as the CLI).
    if env::var("MAKER_INCENTIVE_AUTOPAY").map(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes")).unwrap_or(false) {
        tokio::spawn(incentives::run_autopay(pool.clone(), service.ledger.clone()));
    }
    if let Ok(nats_url) = env::var("NATS_URL") {
        tokio::spawn(run_execution_event_publisher(pool.clone(), nats_url));
    }
    let http = tokio::spawn(run_http(http_addr, HealthState { pool }));
    let grpc = tokio::spawn(
        Server::builder()
            .add_service(OrderRouterServer::new(service))
            .serve_with_shutdown(grpc_addr, shutdown_signal()),
    );
    tokio::select! { result = http => result??, result = grpc => result?? }
    Ok(())
}

fn grpc_channel(name: &str, default: &str) -> Result<Channel> {
    let endpoint = Endpoint::from_shared(env::var(name).unwrap_or_else(|_| default.to_owned()))?;
    Ok(endpoint.connect_lazy())
}

async fn run_http(addr: SocketAddr, state: HealthState) -> Result<()> {
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn healthz() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({ "status": "ok", "service": "order-router" })),
    )
}
async fn readyz(State(state): State<HealthState>) -> impl IntoResponse {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "ready", "service": "order-router" })),
        ),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "status": "not_ready", "error": error.to_string() })),
        ),
    }
}

/// How long an order the engine refused to cancel is left alone before the sweeper retries it.
const EXPIRY_RETRY_BACKOFF: Duration = Duration::from_secs(30);

/// Takes resting orders off the book once their `expires_at` has passed (GTD). Runs every
/// second; each order is cancelled in the engine, marked EXPIRED, and its hold released.
async fn run_order_expiry_sweeper(service: OrderRouterService) {
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let mut backoff: std::collections::HashMap<String, std::time::Instant> = std::collections::HashMap::new();
    loop {
        ticker.tick().await;
        backoff.retain(|_, until| *until > std::time::Instant::now());
        let due = sqlx::query("SELECT order_id FROM orders.orders WHERE status IN ('OPEN','PARTIAL') AND expires_at IS NOT NULL AND expires_at <= now() ORDER BY expires_at LIMIT 200")
            .fetch_all(&service.pool)
            .await;
        let rows = match due {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "order expiry sweep could not read due orders");
                continue;
            }
        };
        for row in rows {
            let order_id: String = row.get("order_id");
            if backoff.contains_key(&order_id) {
                continue;
            }
            match service.expire_order(&order_id).await {
                Ok(true) => tracing::info!(%order_id, "order expired"),
                Ok(false) => {
                    backoff.insert(order_id, std::time::Instant::now() + EXPIRY_RETRY_BACKOFF);
                }
                Err(error) => {
                    tracing::warn!(%order_id, error = %error.message(), "order expiry failed; will retry");
                    backoff.insert(order_id, std::time::Instant::now() + EXPIRY_RETRY_BACKOFF);
                }
            }
        }
    }
}

/// What the sweeper does with an order after asking the engine to cancel it.
#[derive(Debug, PartialEq, Eq)]
enum ExpiryAction {
    /// The engine removed it: mark EXPIRED and release the hold.
    MarkExpired,
    /// The engine did not cancel (already filled, or outcome unknown): leave it and retry later.
    Retry,
}

fn expiry_action(engine_cancelled: bool) -> ExpiryAction {
    if engine_cancelled {
        ExpiryAction::MarkExpired
    } else {
        ExpiryAction::Retry
    }
}

async fn run_pending_order_reconciler(service: OrderRouterService) {
    loop {
        if let Err(error) = reconcile_pending_orders(&service).await {
            tracing::warn!(error = %error.message(), "pending order reconciliation failed");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn reconcile_pending_orders(service: &OrderRouterService) -> Result<(), Status> {
    let query = format!(
        "SELECT order_id, created_at FROM orders.orders
         WHERE status='PENDING'
           AND updated_at < now() - interval '{} seconds'
         ORDER BY updated_at ASC
         LIMIT $1",
        PENDING_RECONCILE_AFTER_SECS
    );
    let rows = sqlx::query(&query)
        .bind(PENDING_RECONCILE_BATCH)
        .fetch_all(&service.pool)
        .await
        .map_err(internal)?;

    for row in rows {
        let order_id: String = row.get("order_id");
        let created_at: DateTime<Utc> = row.get("created_at");
        let hard_timeout =
            created_at < Utc::now() - chrono::Duration::seconds(PENDING_HARD_TIMEOUT_SECS);

        if hard_timeout {
            service
                .mark_pending_cancelled(&order_id, "PENDING_TIMEOUT")
                .await?;
            if let Err(error) = service.release_order_remainder(&order_id).await {
                tracing::warn!(order_id = %order_id, error = %error, "timed-out order hold release deferred");
            }
            continue;
        }

        match service
            .me
            .clone()
            .cancel_order(sarvex_contracts::sarvex::v1::MeCancelOrderRequest {
                order_id: order_id.clone(),
            })
            .await
        {
            Ok(response)
                if response.cancelled
                    || matches!(
                        response.reject_code.as_str(),
                        "ORDER_NOT_FOUND" | "ORDER_NOT_OPEN"
                    ) =>
            {
                service
                    .mark_pending_cancelled(&order_id, "PENDING_RECONCILED")
                    .await?;
                if let Err(error) = service.release_order_remainder(&order_id).await {
                    tracing::warn!(order_id = %order_id, error = %error, "reconciled order hold release deferred");
                }
            }
            Ok(response) => {
                tracing::debug!(
                    order_id = %order_id,
                    reject_code = %response.reject_code,
                    "pending order is still owned by matching engine"
                );
            }
            Err(error) if error.is_unknown_outcome() => {
                tracing::debug!(order_id = %order_id, "pending order cancellation outcome is unknown");
            }
            Err(error) => {
                tracing::warn!(order_id = %order_id, error = %error, "pending order cancellation failed");
            }
        }
    }
    Ok(())
}

#[tonic::async_trait]
impl OrderRouter for OrderRouterService {
    async fn submit_order(
        &self,
        request: Request<SubmitOrderRequest>,
    ) -> Result<Response<SubmitOrderResponse>, Status> {
        let request = request.into_inner();
        validate_submit(&request)?;
        // The authority for the exchange mode: nothing new is accepted outside OPEN.
        self.require_exchange(sarvex_domain::exchange::ExchangeOp::NewOrder)?;
        self.touch_cancel_after(&request.user_id).await;
        if let Some(existing) = self
            .find_order(&request.user_id, None, Some(&request.client_order_id))
            .await?
        {
            return Ok(Response::new(SubmitOrderResponse {
                order: Some(existing),
                reject_code: String::new(),
                reject_reason: String::new(),
                fills: Vec::new(),
            }));
        }
        let order_id = format!("ord_{}", Uuid::new_v4());
        self.insert_pending(&order_id, &request).await?;
        let contract = match self
            .refdata
            .clone()
            .get_contract(sarvex_contracts::sarvex::v1::GetContractRequest {
                ticker: request.ticker.clone(),
            })
            .await
        {
            Ok(contract) => contract.into_inner(),
            Err(error) => {
                self.mark_rejected(&order_id, upstream_code(error.code()))
                    .await?;
                return Ok(Response::new(
                    self.rejected_response(
                        &request.user_id,
                        &order_id,
                        upstream_code(error.code()),
                        error.message(),
                    )
                    .await?,
                ));
            }
        };
        // Per-key caps: the authority. The gateway already checked; this holds on every path.
        if !request.key_limits_json.trim().is_empty() {
            if let Some(violation) = self.check_key_limits(&request, &contract).await? {
                self.mark_rejected(&order_id, sarvex_domain::guards::KEY_LIMIT_EXCEEDED).await?;
                return Ok(Response::new(
                    self.rejected_response(
                        &request.user_id,
                        &order_id,
                        sarvex_domain::guards::KEY_LIMIT_EXCEEDED,
                        &violation.message,
                    )
                    .await?,
                ));
            }
        }
        if contract.state != sarvex_contracts::sarvex::v1::ContractState::Open as i32 {
            self.mark_rejected(&order_id, "CONTRACT_NOT_OPEN").await?;
            return Ok(Response::new(
                self.rejected_response(
                    &request.user_id,
                    &order_id,
                    "CONTRACT_NOT_OPEN",
                    "contract is not open",
                )
                .await?,
            ));
        }
        // Book creation is a control-plane operation owned by me-core. The
        // router makes it idempotent for MVP startup: an already-created book
        // is harmless, while submit_order remains the authoritative failure
        // point if me-core is unavailable or the contract is invalid.
        let _ = self
            .me
            .add_book(AddBookRequest {
                ticker: contract.ticker.clone(),
                kind: contract.kind,
                tick_size: contract.tick_size,
                min_price_ticks: contract.min_price_ticks,
                max_price_ticks: contract.max_price_ticks,
            })
            .await;
        let (portfolio, halted) = self.event_flags(&request.ticker).await?;
        if halted {
            self.mark_rejected(&order_id, "EVENT_HALTED").await?;
            return Ok(Response::new(
                self.rejected_response(
                    &request.user_id,
                    &order_id,
                    "EVENT_HALTED",
                    "trading is halted for this event",
                )
                .await?,
            ));
        }
        let risk = match self
            .risk
            .clone()
            .pre_trade_check(sarvex_contracts::sarvex::v1::PreTradeCheckRequest {
                user_id: request.user_id.clone(),
                ticker: request.ticker.clone(),
                side: request.side,
                action: request.action,
                price_ticks: request.price_ticks,
                count: request.count,
            })
            .await
        {
            Ok(response) => response.into_inner(),
            Err(error) => {
                self.mark_rejected(&order_id, upstream_code(error.code()))
                    .await?;
                return Err(internal(error));
            }
        };
        if !risk.approved {
            self.mark_rejected(&order_id, &risk.reject_code).await?;
            return Ok(Response::new(
                self.rejected_response(
                    &request.user_id,
                    &order_id,
                    &risk.reject_code,
                    &risk.reject_reason,
                )
                .await?,
            ));
        }
        // Reduce-only: the order may only close what the account holds (and has
        // not promised to other working orders). Anything that would open or
        // flip a position is refused, so a stop or take-profit can never turn
        // into a new position after the original one is gone.
        if request.reduce_only && risk.opening_qty > 0 {
            let (code, reason) = if risk.closing_qty == 0 {
                ("REDUCE_ONLY_NO_POSITION", "reduce-only order has no position to reduce")
            } else {
                ("REDUCE_ONLY_WOULD_INCREASE", "reduce-only order is larger than the position it can close")
            };
            self.mark_rejected(&order_id, code).await?;
            return Ok(Response::new(
                self.rejected_response(&request.user_id, &order_id, code, reason)
                    .await?,
            ));
        }
        if let Err(error) = self
            .set_position_reservations(&order_id, risk.opening_qty, risk.closing_qty)
            .await
        {
            self.mark_rejected(&order_id, "RESERVATION_FAILED").await?;
            return Err(error);
        }
        let (hold_id, hold_amount) = if portfolio {
            // Cross margin: one requirement per account and event, held by risk-svc.
            // Released by `run_margin_release_worker` once the order is terminal and its
            // fills are applied, so a rejected or cancelled order needs no cleanup here.
            match self
                .risk
                .clone()
                .reserve_order(ReserveOrderRequest {
                    user_id: request.user_id.clone(),
                    order_id: order_id.clone(),
                    ticker: request.ticker.clone(),
                    side: request.side,
                    action: request.action,
                    price_ticks: request.price_ticks,
                    count: request.count,
                    idempotency_key: format!("order:{order_id}:margin"),
                })
                .await
            {
                Ok(decision) => {
                    let decision = decision.into_inner();
                    if !decision.approved {
                        self.mark_rejected(&order_id, &decision.reject_code).await?;
                        return Ok(Response::new(
                            self.rejected_response(
                                &request.user_id,
                                &order_id,
                                &decision.reject_code,
                                &decision.reject_reason,
                            )
                            .await?,
                        ));
                    }
                }
                Err(error) => {
                    self.mark_rejected(&order_id, "MARGIN_RESERVE_FAILED").await?;
                    return Err(internal(error));
                }
            }
            (String::new(), 0)
        } else if risk.required_hold_micro_usdc > 0 {
            // Reserve the worst-case taker fee with the order so it can always be paid
            // (zero while the fee is zero). Unused reserve is released with the hold.
            let fee_reserve = order_fee_reserve(&contract, request.action, request.price_ticks, request.count, risk.required_hold_micro_usdc);
            let hold = match self
                .ledger
                .clone()
                .place_hold(sarvex_contracts::sarvex::v1::PlaceHoldRequest {
                    idempotency_key: format!("order:{order_id}:hold"),
                    user_id: request.user_id.clone(),
                    amount_micro_usdc: risk.required_hold_micro_usdc + fee_reserve,
                    reason: format!("ORDER:{order_id}"),
                })
                .await
            {
                Ok(hold) => hold.into_inner(),
                Err(error) => {
                    self.mark_rejected(&order_id, "HOLD_FAILED").await?;
                    return Err(internal(error));
                }
            };
            (hold.hold_id, risk.required_hold_micro_usdc + fee_reserve)
        } else {
            (String::new(), 0)
        };
        if let Err(error) = self.attach_hold(&order_id, &hold_id, hold_amount).await {
            if !hold_id.is_empty() {
                let _ = self.release_hold(&hold_id, hold_amount, &order_id).await;
            }
            self.mark_rejected(&order_id, "HOLD_ATTACH_FAILED").await?;
            return Err(error);
        }
        let me_response = match self
            .me
            .submit_order(sarvex_contracts::sarvex::v1::MeSubmitOrderRequest {
                order_id: order_id.clone(),
                user_id: request.user_id.clone(),
                hold_id: hold_id.clone(),
                ticker: request.ticker.clone(),
                side: request.side,
                action: request.action,
                // Order prices are in their outcome's terms (Kalshi); me-core
                // matches on the single YES book.
                price_ticks: book_price(contract.kind, request.side, request.price_ticks),
                count: request.count,
                flags: flags_for(request.tif, request.post_only, request.reduce_only),
                stp: request.stp,
            })
            .await
        {
            Ok(response) => response,
            Err(error) if error.is_unknown_outcome() => {
                tracing::warn!(order_id = %order_id, "matching outcome unknown; retaining PENDING order and hold");
                let order = self
                    .find_order(&request.user_id, Some(&order_id), None)
                    .await?
                    .ok_or_else(|| internal("pending order disappeared"))?;
                return Ok(Response::new(SubmitOrderResponse {
                    order: Some(order),
                    reject_code: "ACK_UNKNOWN".to_owned(),
                    reject_reason: "matching outcome must be reconciled by order_id".to_owned(),
                    fills: Vec::new(),
                }));
            }
            Err(error) if error.was_rejected_before_enqueue() => {
                if !hold_id.is_empty() {
                    self.release_hold(&hold_id, hold_amount, &order_id).await?;
                }
                self.mark_rejected(&order_id, "ME_QUEUE_FULL").await?;
                return Ok(Response::new(
                    self.rejected_response(
                        &request.user_id,
                        &order_id,
                        "ME_QUEUE_FULL",
                        "matching engine queue is full",
                    )
                    .await?,
                ));
            }
            Err(error) => {
                if !hold_id.is_empty() {
                    self.release_hold(&hold_id, hold_amount, &order_id).await?;
                }
                self.mark_rejected(&order_id, "ME_REQUEST_FAILED").await?;
                return Err(internal(error.to_string()));
            }
        };
        if !me_response.accepted {
            if !hold_id.is_empty() {
                self.release_hold(&hold_id, hold_amount, &order_id).await?;
            }
            self.mark_rejected(&order_id, &me_response.reject_code)
                .await?;
            return Ok(Response::new(
                self.rejected_response(
                    &request.user_id,
                    &order_id,
                    &me_response.reject_code,
                    "matching engine rejected the order",
                )
                .await?,
            ));
        }
        let fills = match self
            .persist_fills(
                &request,
                contract.kind,
                contract.tick_value_micro,
                &order_id,
                &hold_id,
                &me_response.fills,
            )
            .await
        {
            Ok(fills) => fills,
            Err(error) => {
                tracing::error!(order_id = %order_id, error = %error.message(), "accepted order could not be persisted; reconciliation required");
                return Err(error);
            }
        };
        if request.tif == 2 && fills.is_empty() && !hold_id.is_empty() {
            self.release_hold(&hold_id, hold_amount, &order_id).await?;
        }
        let order = self
            .find_order(&request.user_id, Some(&order_id), None)
            .await?
            .ok_or_else(|| internal("accepted order disappeared"))?;
        Ok(Response::new(SubmitOrderResponse {
            order: Some(order),
            fills,
            reject_code: String::new(),
            reject_reason: String::new(),
        }))
    }

    async fn cancel_order(
        &self,
        request: Request<CancelOrderRequest>,
    ) -> Result<Response<CancelOrderResponse>, Status> {
        // Users cannot cancel while the exchange is CLOSED; the router's own jobs (dead man's
        // switch) mark their requests and always can.
        if !request.metadata().contains_key(exchange_ctl::SYSTEM_METADATA) {
            self.require_exchange(sarvex_domain::exchange::ExchangeOp::Cancel)?;
        }
        let request = request.into_inner();
        if request.user_id.trim().is_empty() || request.order_id.trim().is_empty() {
            return Err(Status::invalid_argument(
                "user_id and order_id are required",
            ));
        }
        let existing = self
            .find_order(&request.user_id, Some(&request.order_id), None)
            .await?
            .ok_or_else(|| Status::not_found("order not found"))?;
        if matches!(
            existing.status,
            x if x == OrderStatus::Filled as i32
                || x == OrderStatus::Cancelled as i32
                || x == OrderStatus::Rejected as i32
                || x == OrderStatus::Expired as i32
        ) {
            return Ok(Response::new(CancelOrderResponse {
                order: Some(existing),
                reject_code: "ORDER_TERMINAL".to_owned(),
                reject_reason: "order is already terminal".to_owned(),
            }));
        }
        let me_response = match self
            .me
            .cancel_order(sarvex_contracts::sarvex::v1::MeCancelOrderRequest {
                order_id: request.order_id.clone(),
            })
            .await
        {
            Ok(response) => response,
            Err(error) if error.is_unknown_outcome() => {
                return Ok(Response::new(CancelOrderResponse {
                    order: Some(existing),
                    reject_code: "CANCEL_UNKNOWN".to_owned(),
                    reject_reason: "matching engine cancellation outcome is unknown".to_owned(),
                }))
            }
            Err(error) => return Err(internal(error.to_string())),
        };
        if !me_response.cancelled {
            return Ok(Response::new(CancelOrderResponse {
                order: Some(existing),
                reject_code: me_response.reject_code,
                reject_reason: "matching engine did not cancel the order".to_owned(),
            }));
        }
        sqlx::query("UPDATE orders.orders SET status='CANCELLED', cancelled_count=GREATEST(count-filled_count, 0), updated_at=now() WHERE order_id=$1 AND user_id=$2 AND status IN ('PENDING','OPEN','PARTIAL')")
            .bind(&request.order_id)
            .bind(&request.user_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        if let Err(error) = self.release_order_remainder(&request.order_id).await {
            tracing::warn!(order_id = %request.order_id, error = %error, "order cancelled but hold release remains pending");
        }
        let order = self
            .find_order(&request.user_id, Some(&request.order_id), None)
            .await?;
        Ok(Response::new(CancelOrderResponse {
            order,
            reject_code: String::new(),
            reject_reason: String::new(),
        }))
    }

    async fn amend_order(
        &self,
        request: Request<AmendOrderRequest>,
    ) -> Result<Response<AmendOrderResponse>, Status> {
        self.require_exchange(sarvex_domain::exchange::ExchangeOp::NewOrder)?;
        let request = request.into_inner();
        if request.user_id.trim().is_empty() || request.order_id.trim().is_empty() {
            return Err(Status::invalid_argument(
                "user_id and order_id are required",
            ));
        }
        if request.new_price_ticks <= 0 || request.new_count <= 0 {
            return Err(Status::invalid_argument(
                "new price and count must be positive",
            ));
        }
        let existing = self
            .find_order(&request.user_id, Some(&request.order_id), None)
            .await?
            .ok_or_else(|| Status::not_found("order not found"))?;
        if !matches!(
            existing.status,
            x if x == OrderStatus::Open as i32 || x == OrderStatus::Partial as i32
        ) {
            return Ok(Response::new(AmendOrderResponse {
                order: Some(existing),
                reject_code: "ORDER_NOT_AMENDABLE".to_owned(),
            }));
        }
        if request.new_count < existing.filled_count {
            return Ok(Response::new(AmendOrderResponse {
                order: Some(existing),
                reject_code: "COUNT_BELOW_FILLED".to_owned(),
            }));
        }
        if self.event_flags(&existing.ticker).await?.0 {
            // Margin is reserved per order; cancel and re-submit instead.
            return Ok(Response::new(AmendOrderResponse {
                order: Some(existing),
                reject_code: "AMEND_NOT_SUPPORTED".to_owned(),
            }));
        }
        let contract = self
            .refdata
            .clone()
            .get_contract(sarvex_contracts::sarvex::v1::GetContractRequest {
                ticker: existing.ticker.clone(),
            })
            .await
            .map_err(internal)?
            .into_inner();
        let required_hold = fill_hold_amount(
            &contract,
            existing.side,
            existing.action,
            request.new_price_ticks,
            request.new_count,
        )?;
        let hold_amount: i64 = sqlx::query_scalar(
            "SELECT hold_amount_micro_usdc FROM orders.orders WHERE order_id=$1 AND user_id=$2",
        )
        .bind(&request.order_id)
        .bind(&request.user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let required_hold = required_hold
            + order_fee_reserve(
                &contract,
                existing.action,
                book_price(contract.kind, existing.side, request.new_price_ticks),
                request.new_count,
                required_hold,
            );
        if required_hold != hold_amount {
            return Ok(Response::new(AmendOrderResponse {
                order: Some(existing),
                reject_code: "HOLD_RECONCILIATION_REQUIRED".to_owned(),
            }));
        }
        let me_response = match self
            .me
            .amend_order(sarvex_contracts::sarvex::v1::MeAmendOrderRequest {
                order_id: request.order_id.clone(),
                new_price_ticks: book_price(contract.kind, existing.side, request.new_price_ticks),
                new_count: request.new_count,
            })
            .await
        {
            Ok(response) => response,
            Err(error) if error.is_unknown_outcome() => {
                return Ok(Response::new(AmendOrderResponse {
                    order: Some(existing),
                    reject_code: "AMEND_UNKNOWN".to_owned(),
                }))
            }
            Err(error) => return Err(internal(error.to_string())),
        };
        if !me_response.amended {
            return Ok(Response::new(AmendOrderResponse {
                order: Some(existing),
                reject_code: me_response.reject_code,
            }));
        }
        sqlx::query("UPDATE orders.orders SET price_ticks=$1, count=$2, updated_at=now() WHERE order_id=$3 AND user_id=$4 AND status IN ('OPEN','PARTIAL')")
            .bind(request.new_price_ticks)
            .bind(request.new_count)
            .bind(&request.order_id)
            .bind(&request.user_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let order = self
            .find_order(&request.user_id, Some(&request.order_id), None)
            .await?;
        Ok(Response::new(AmendOrderResponse {
            order,
            reject_code: String::new(),
        }))
    }

    async fn get_order(
        &self,
        request: Request<GetOrderRequest>,
    ) -> Result<Response<Order>, Status> {
        let request = request.into_inner();
        let (order_id, client_order_id) = match request.key {
            Some(sarvex_contracts::sarvex::v1::get_order_request::Key::OrderId(value)) => {
                (Some(value), None)
            }
            Some(sarvex_contracts::sarvex::v1::get_order_request::Key::ClientOrderId(value)) => {
                (None, Some(value))
            }
            None => {
                return Err(Status::invalid_argument(
                    "order_id or client_order_id is required",
                ))
            }
        };
        self.find_order(
            &request.user_id,
            order_id.as_deref(),
            client_order_id.as_deref(),
        )
        .await?
        .map(Response::new)
        .ok_or_else(|| Status::not_found("order not found"))
    }

    async fn list_orders(
        &self,
        request: Request<ListOrdersRequest>,
    ) -> Result<Response<ListOrdersResponse>, Status> {
        let request = request.into_inner();
        if request.user_id.trim().is_empty() {
            return Err(Status::invalid_argument("user_id is required"));
        }
        let limit = request.limit.clamp(1, 100) as i64;
        let mut query = QueryBuilder::new(ORDER_SELECT);
        query.push(" WHERE user_id = ").push_bind(request.user_id);
        if !request.ticker.trim().is_empty() {
            query.push(" AND ticker = ").push_bind(&request.ticker);
        }
        if request.status != OrderStatus::Unspecified as i32 {
            query
                .push(" AND status = ")
                .push_bind(status_name(request.status)?);
        }
        query
            .push(" ORDER BY created_at DESC, order_id DESC LIMIT ")
            .push_bind(limit);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(Response::new(ListOrdersResponse {
            orders: rows.iter().map(order_from_row).collect(),
            next_cursor: String::new(),
        }))
    }

    async fn list_fills(
        &self,
        request: Request<ListFillsRequest>,
    ) -> Result<Response<ListFillsResponse>, Status> {
        let request = request.into_inner();
        let limit = request.limit.clamp(1, 500) as i64;
        let mut query = QueryBuilder::new("SELECT fill_id, ticker, global_seq, contract_seq, maker_order_id, taker_order_id, maker_user_id, taker_user_id, maker_hold_id, taker_hold_id, maker_side, maker_action, taker_side, taker_action, price_ticks, count, aggressor_side, maker_fee_micro_usdc, taker_fee_micro_usdc, created_at FROM orders.fills WHERE global_seq >= ");
        let cursor_seq = if request.cursor.trim().is_empty() {
            None
        } else {
            Some(
                request
                    .cursor
                    .parse::<u64>()
                    .map_err(|_| Status::invalid_argument("cursor must be a global sequence"))?,
            )
        };
        let from_global_seq = cursor_seq
            .map(|seq| seq.saturating_add(1))
            .unwrap_or(request.from_global_seq);
        query.push_bind(from_global_seq as i64);
        if request.to_global_seq > 0 {
            query
                .push(" AND global_seq <= ")
                .push_bind(request.to_global_seq as i64);
        }
        if !request.ticker.trim().is_empty() {
            query.push(" AND ticker = ").push_bind(request.ticker);
        }
        if !request.user_id.trim().is_empty() {
            query
                .push(" AND (maker_user_id = ")
                .push_bind(&request.user_id)
                .push(" OR taker_user_id = ")
                .push_bind(&request.user_id)
                .push(")");
        }
        if !request.order_id.trim().is_empty() {
            query
                .push(" AND (maker_order_id = ")
                .push_bind(&request.order_id)
                .push(" OR taker_order_id = ")
                .push_bind(&request.order_id)
                .push(")");
        }
        if let Some(from_time) = request.from_time.as_ref().and_then(timestamp_to_datetime) {
            query.push(" AND created_at >= ").push_bind(from_time);
        }
        if let Some(to_time) = request.to_time.as_ref().and_then(timestamp_to_datetime) {
            query.push(" AND created_at <= ").push_bind(to_time);
        }
        query
            .push(" ORDER BY global_seq ASC LIMIT ")
            .push_bind(limit);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let fills: Vec<_> = rows.iter().map(fill_record_from_row).collect();
        let next_cursor = if fills.len() == limit as usize {
            fills
                .last()
                .map(|fill| fill.global_seq.to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(Response::new(ListFillsResponse { fills, next_cursor }))
    }
}

impl OrderRouterService {
    /// `(uses cross margin, trading halted)` for the event a contract belongs to.
    async fn event_flags(&self, ticker: &str) -> Result<(bool, bool), Status> {
        if !self.portfolio_enabled {
            return Ok((false, false));
        }
        event_flags(&self.pool, ticker).await
    }

    /// Expires one resting order. `Ok(true)` when it was removed and marked EXPIRED.
    async fn expire_order(&self, order_id: &str) -> Result<bool, Status> {
        let me_response = match self
            .me
            .cancel_order(sarvex_contracts::sarvex::v1::MeCancelOrderRequest {
                order_id: order_id.to_owned(),
            })
            .await
        {
            Ok(response) => response,
            Err(error) if error.is_unknown_outcome() => return Ok(false),
            Err(error) => return Err(internal(error.to_string())),
        };
        if expiry_action(me_response.cancelled) == ExpiryAction::Retry {
            return Ok(false);
        }
        // The status guard keeps this from overwriting a fill or cancel that landed meanwhile.
        let updated = sqlx::query("UPDATE orders.orders SET status='EXPIRED', expired_count=GREATEST(count-filled_count-cancelled_count, 0), updated_at=now() WHERE order_id=$1 AND status IN ('OPEN','PARTIAL')")
            .bind(order_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        if let Err(error) = self.release_order_remainder(order_id).await {
            tracing::warn!(%order_id, error = %error, "order expired but hold release remains pending");
        }
        Ok(updated.rows_affected() > 0)
    }

    async fn release_order_remainder(&self, order_id: &str) -> Result<(), Status> {
        release_order_remainder(&self.pool, &self.ledger, &self.refdata, order_id).await
    }
    async fn insert_pending(
        &self,
        order_id: &str,
        request: &SubmitOrderRequest,
    ) -> Result<(), Status> {
        sqlx::query("INSERT INTO orders.orders (order_id, user_id, client_order_id, ticker, side, action, price_ticks, count, tif, post_only, reduce_only, stp, status, expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'PENDING',$13)").bind(order_id).bind(&request.user_id).bind(&request.client_order_id).bind(&request.ticker).bind(request.side).bind(request.action).bind(request.price_ticks).bind(request.count).bind(request.tif).bind(request.post_only).bind(request.reduce_only).bind(request.stp).bind(request.expires_at.as_ref().and_then(timestamp_to_datetime)).execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }

    async fn attach_hold(&self, order_id: &str, hold_id: &str, amount: i64) -> Result<(), Status> {
        sqlx::query("UPDATE orders.orders SET hold_id=$1, hold_amount_micro_usdc=$2, updated_at=now() WHERE order_id=$3").bind(hold_id).bind(amount).bind(order_id).execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }

    async fn set_position_reservations(
        &self,
        order_id: &str,
        opening_qty: i64,
        closing_qty: i64,
    ) -> Result<(), Status> {
        sqlx::query("UPDATE orders.orders SET opening_qty_reserved=$1, closing_qty_reserved=$2, updated_at=now() WHERE order_id=$3")
            .bind(opening_qty)
            .bind(closing_qty)
            .bind(order_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn mark_rejected(&self, order_id: &str, code: &str) -> Result<(), Status> {
        sqlx::query("UPDATE orders.orders SET status='REJECTED', reject_code=$1, updated_at=now() WHERE order_id=$2").bind(code).bind(order_id).execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }

    async fn mark_pending_cancelled(&self, order_id: &str, code: &str) -> Result<(), Status> {
        sqlx::query(
            "UPDATE orders.orders
             SET status='CANCELLED',
                 cancelled_count=GREATEST(count-filled_count-expired_count, 0),
                 reject_code=$1,
                 updated_at=now()
             WHERE order_id=$2 AND status='PENDING'",
        )
        .bind(code)
        .bind(order_id)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    async fn release_hold(&self, hold_id: &str, amount: i64, order_id: &str) -> Result<(), Status> {
        self.ledger
            .clone()
            .release_hold(sarvex_contracts::sarvex::v1::ReleaseHoldRequest {
                idempotency_key: format!("order:{order_id}:hold-release"),
                hold_id: hold_id.to_owned(),
                amount_micro_usdc: amount,
                reason_code: "ORDER_REJECTED".to_owned(),
            })
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn rejected_response(
        &self,
        user_id: &str,
        order_id: &str,
        code: &str,
        reason: &str,
    ) -> Result<SubmitOrderResponse, Status> {
        let order = self
            .find_order(user_id, Some(order_id), None)
            .await?
            .ok_or_else(|| internal("rejected order disappeared"))?;
        Ok(SubmitOrderResponse {
            order: Some(order),
            fills: Vec::new(),
            reject_code: code.to_owned(),
            reject_reason: reason.to_owned(),
        })
    }

    async fn find_order(
        &self,
        user_id: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> Result<Option<Order>, Status> {
        let mut query = QueryBuilder::new(ORDER_SELECT);
        query.push(" WHERE ");
        if let Some(order_id) = order_id {
            query.push("order_id = ").push_bind(order_id);
        } else {
            query.push("user_id = ").push_bind(user_id);
            query
                .push(" AND client_order_id = ")
                .push_bind(client_order_id.unwrap_or_default());
        }
        let row = query
            .build()
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.as_ref().map(order_from_row))
    }

    /// Re-checks the API key's caps carried in the request (same rule as the gateway) and
    /// records the day's notional for keys with a daily cap. `Ok(Some(_))` = rejected.
    async fn check_key_limits(
        &self,
        request: &SubmitOrderRequest,
        contract: &sarvex_contracts::sarvex::v1::Contract,
    ) -> Result<Option<sarvex_domain::guards::GuardViolation>, Status> {
        let limits = match sarvex_domain::guards::KeyLimits::from_json(&request.key_limits_json) {
            Ok(limits) => limits,
            Err(message) => {
                return Ok(Some(sarvex_domain::guards::GuardViolation { limit: "unreadable", message }))
            }
        };
        let (notional, _) = key_order_notional(contract, request.action, request.price_ticks, request.count);
        let track_daily = limits.max_daily_notional_micro_usdc.is_some() && !request.api_key_id.is_empty();
        let used: i64 = if track_daily {
            sqlx::query_scalar("SELECT notional_micro_usdc FROM orders.key_daily_usage WHERE api_key_id=$1 AND usage_date=(now() AT TIME ZONE 'utc')::date")
                .bind(&request.api_key_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?
                .unwrap_or(0)
        } else {
            0
        };
        if let Err(violation) = sarvex_domain::guards::check_order(
            &limits,
            &sarvex_domain::guards::OrderContext {
                ticker: &request.ticker,
                event_ticker: &contract.event_ticker,
                count: request.count,
                notional_micro_usdc: notional,
                daily_notional_used_micro_usdc: used,
            },
        ) {
            return Ok(Some(violation));
        }
        if track_daily {
            sqlx::query("INSERT INTO orders.key_daily_usage (api_key_id, usage_date, notional_micro_usdc, orders_submitted) VALUES ($1, (now() AT TIME ZONE 'utc')::date, $2, 1) ON CONFLICT (api_key_id, usage_date) DO UPDATE SET notional_micro_usdc = orders.key_daily_usage.notional_micro_usdc + EXCLUDED.notional_micro_usdc, orders_submitted = orders.key_daily_usage.orders_submitted + 1, updated_at = now()")
                .bind(&request.api_key_id)
                .bind(notional)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
        }
        Ok(None)
    }

    async fn persist_fills(
        &self,
        request: &SubmitOrderRequest,
        kind: i32,
        tick_value_micro: i64,
        order_id: &str,
        hold_id: &str,
        fills: &[sarvex_contracts::sarvex::v1::MeFill],
    ) -> Result<Vec<Fill>, Status> {
        // Fees come from the one schedule in sarvex-domain; the engine's own fee fields are
        // ignored. At 0 bps both are 0 and nothing downstream changes.
        let schedule = sarvex_domain::fees::FeeSchedule::current();
        // Contracts of this (taker) order that close an existing position: they are consumed
        // first, as the position goes to zero before anything opens.
        let mut taker_closing_left: i64 = sqlx::query_scalar("SELECT closing_qty_reserved FROM orders.orders WHERE order_id=$1")
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?
            .unwrap_or(0);
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let mut response_fills = Vec::new();
        let mut filled_qty = 0_i64;
        let mut notional = 0_i64;
        for fill in fills {
            // Each leg is charged on the price of the side it trades (fees::binary_leg_basis_micro).
            // This is the figure returned with the order; posting recomputes it from the fill's
            // actual opening/closing split and corrects the row if a concurrent fill changed it.
            let is_binary = kind == ContractKind::Binary as i32;
            let buy = sarvex_contracts::sarvex::v1::Action::Buy as i32;
            let (maker_basis, taker_basis) = if is_binary {
                let taker_closing = if fill.taker_order_id == order_id {
                    let closing = fill.count.min(taker_closing_left.max(0));
                    taker_closing_left -= closing;
                    closing
                } else {
                    0
                };
                (
                    sarvex_domain::fees::binary_leg_basis_micro(fill.maker_action == buy, leg_price(kind, fill.maker_side, fill.price_ticks), fill.count, 0),
                    sarvex_domain::fees::binary_leg_basis_micro(
                        fill.taker_action == buy,
                        leg_price(kind, fill.taker_side, fill.price_ticks),
                        fill.count - taker_closing,
                        taker_closing,
                    ),
                )
            } else {
                let notional = sarvex_domain::fees::trade_notional_micro(false, fill.price_ticks, fill.count, tick_value_micro);
                (notional, notional)
            };
            let maker_fee = schedule.maker_fee_micro(maker_basis);
            let taker_fee = schedule.taker_fee_micro(taker_basis);
            sqlx::query("INSERT INTO orders.fills (fill_id, ticker, global_seq, contract_seq, maker_order_id, taker_order_id, maker_user_id, taker_user_id, maker_hold_id, taker_hold_id, maker_side, maker_action, taker_side, taker_action, price_ticks, count, aggressor_side, maker_fee_micro_usdc, taker_fee_micro_usdc) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19) ON CONFLICT (fill_id) DO NOTHING").bind(&fill.fill_id).bind(&fill.ticker).bind(fill.global_seq as i64).bind(fill.contract_seq as i64).bind(&fill.maker_order_id).bind(&fill.taker_order_id).bind(&fill.maker_user_id).bind(&fill.taker_user_id).bind(&fill.maker_hold_id).bind(&fill.taker_hold_id).bind(fill.maker_side).bind(fill.maker_action).bind(fill.taker_side).bind(fill.taker_action).bind(fill.price_ticks).bind(fill.count).bind(fill.aggressor_side).bind(maker_fee).bind(taker_fee).execute(&mut *tx).await.map_err(internal)?;
            sqlx::query("INSERT INTO orders.fill_posting_outbox (fill_id) VALUES ($1) ON CONFLICT (fill_id) DO NOTHING").bind(&fill.fill_id).execute(&mut *tx).await.map_err(internal)?;
            let subject = execution_fills_subject(&fill.ticker);
            let event_payload = serde_json::json!({
                "schema_version": 1,
                "event_id": fill.fill_id,
                "event_type": "MeFill",
                "subject": subject,
                "global_seq": fill.global_seq,
                "contract_seq": fill.contract_seq,
                "payload": {
                    "ticker": fill.ticker,
                    "maker_order_id": fill.maker_order_id,
                    "taker_order_id": fill.taker_order_id,
                    "maker_user_id": fill.maker_user_id,
                    "taker_user_id": fill.taker_user_id,
                    "maker_hold_id": fill.maker_hold_id,
                    "taker_hold_id": fill.taker_hold_id,
                    "price_ticks": fill.price_ticks,
                    "yes_price_ticks": if kind == ContractKind::Binary as i32 { Some(fill.price_ticks) } else { None },
                    "no_price_ticks": if kind == ContractKind::Binary as i32 { Some(sarvex_me_client::BINARY_PAYOUT_TICKS - fill.price_ticks) } else { None },
                    "count": fill.count,
                    "aggressor_side": fill.aggressor_side,
                    "maker_side": fill.maker_side,
                    "maker_action": fill.maker_action,
                    "taker_side": fill.taker_side,
                    "taker_action": fill.taker_action,
                    "maker_fee_micro_usdc": maker_fee,
                    "taker_fee_micro_usdc": taker_fee
                }
            });
            sqlx::query("INSERT INTO orders.execution_event_outbox (event_id, subject, event_type, global_seq, contract_seq, payload) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (event_id) DO NOTHING")
                .bind(&fill.fill_id)
                .bind(subject)
                .bind("MeFill")
                .bind(fill.global_seq as i64)
                .bind(fill.contract_seq as i64)
                .bind(event_payload)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            // fill.price_ticks is the YES-book price; each order is
            // tracked in its own outcome's terms.
            let maker_price = leg_price(kind, fill.maker_side, fill.price_ticks);
            let taker_price = leg_price(kind, fill.taker_side, fill.price_ticks);
            update_order_fill(&mut tx, &fill.maker_order_id, fill.count, maker_price).await?;
            if fill.taker_order_id != fill.maker_order_id {
                update_order_fill(&mut tx, &fill.taker_order_id, fill.count, taker_price).await?;
            }
            if fill.taker_order_id == order_id {
                filled_qty += fill.count;
                notional += fill.count.saturating_mul(taker_price);
                response_fills.push(Fill {
                    fill_id: fill.fill_id.clone(),
                    order_id: order_id.to_owned(),
                    ticker: fill.ticker.clone(),
                    price_ticks: taker_price,
                    count: fill.count,
                    aggressor_side: fill.aggressor_side,
                    fee_micro_usdc: taker_fee,
                    ts: fill.ts,
                    seq: fill.global_seq,
                });
            }
        }
        if filled_qty == 0 {
            let status = if request.tif == 2 {
                "CANCELLED"
            } else {
                "OPEN"
            };
            sqlx::query("UPDATE orders.orders SET status=$1, cancelled_count=CASE WHEN $1='CANCELLED' THEN GREATEST(count-filled_count, 0) ELSE cancelled_count END, updated_at=now() WHERE order_id=$2")
                .bind(status)
                .bind(order_id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        } else {
            let avg = notional / filled_qty;
            let status = if filled_qty >= request.count {
                "FILLED"
            } else if request.tif == 2 {
                "CANCELLED"
            } else {
                "PARTIAL"
            };
            sqlx::query("UPDATE orders.orders SET avg_fill_price_ticks=$1, status=$2, cancelled_count=CASE WHEN $2='CANCELLED' THEN GREATEST(count-filled_count, 0) ELSE cancelled_count END, updated_at=now() WHERE order_id=$3").bind(avg).bind(status).bind(order_id).execute(&mut *tx).await.map_err(internal)?;
        }
        sqlx::query("UPDATE orders.orders SET hold_id=COALESCE(hold_id,$1) WHERE order_id=$2")
            .bind(hold_id)
            .bind(order_id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(response_fills)
    }
}

async fn run_execution_event_publisher(pool: PgPool, nats_url: String) {
    loop {
        let publisher = match EventPublisher::connect(&nats_url).await {
            Ok(publisher) => publisher,
            Err(error) => {
                tracing::warn!(error = %error, "NATS connection unavailable; retrying execution event publisher");
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        tracing::info!(nats_url = %nats_url, "execution event publisher connected");
        loop {
            let rows = match sqlx::query("SELECT event_id, subject, payload FROM orders.execution_event_outbox WHERE status='PENDING' AND next_attempt_at <= now() ORDER BY global_seq ASC LIMIT 100")
                .fetch_all(&pool)
                .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::warn!(error = %error, "execution event outbox read failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            if rows.is_empty() {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            for row in rows {
                let event_id: String = row.get("event_id");
                let subject: String = row.get("subject");
                let payload: serde_json::Value = row.get("payload");
                let bytes = match serde_json::to_vec(&payload) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        mark_event_failed(&pool, &event_id, error.to_string()).await;
                        continue;
                    }
                };
                let published: Result<(), String> = publisher
                    .publish(subject, bytes)
                    .await
                    .map_err(|error| error.to_string());
                match published {
                    Ok(()) => {
                        let _ = sqlx::query("UPDATE orders.execution_event_outbox SET status='POSTED', attempts=attempts+1, posted_at=now() WHERE event_id=$1")
                            .bind(&event_id)
                            .execute(&pool)
                            .await;
                    }
                    Err(error) => {
                        tracing::warn!(event_id = %event_id, error = %error, "execution event publish failed");
                        let _ = sqlx::query("UPDATE orders.execution_event_outbox SET attempts=attempts+1, last_error=$2, next_attempt_at=now()+interval '2 seconds' WHERE event_id=$1")
                            .bind(&event_id)
                            .bind(error)
                            .execute(&pool)
                            .await;
                    }
                }
            }
        }
    }
}

async fn event_flags(pool: &PgPool, ticker: &str) -> Result<(bool, bool), Status> {
    let row = sqlx::query("SELECT e.margin_model, e.trading_halted FROM refdata.contracts c JOIN refdata.events e ON e.event_ticker = c.event_ticker WHERE c.ticker = $1")
        .bind(ticker)
        .fetch_optional(pool)
        .await
        .map_err(internal)?;
    Ok(row
        .map(|row| {
            (
                row.get::<String, _>("margin_model") == "PORTFOLIO",
                row.get::<bool, _>("trading_halted"),
            )
        })
        .unwrap_or((false, false)))
}

/// Gives margin back for PORTFOLIO orders that are finished (filled, cancelled, expired or
/// rejected) once all of their fills have been applied to margin, in that order (CM-02).
/// This covers user cancels, expiries, IOC remainders and orders rejected after reserving.
async fn run_margin_release_worker(pool: PgPool, risk: RiskClient<Channel>) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let rows = match sqlx::query(
            "SELECT m.order_id, m.user_id, COALESCE((SELECT MAX(f.global_seq) FROM orders.fills f WHERE f.maker_order_id = m.order_id OR f.taker_order_id = m.order_id), 0)::BIGINT AS last_seq
             FROM risk.margin_orders m
             JOIN orders.orders o ON o.order_id = m.order_id
             WHERE o.status IN ('FILLED','CANCELLED','EXPIRED','REJECTED')
               AND o.updated_at < now() - interval '1 second'
               AND NOT EXISTS (
                 SELECT 1 FROM orders.fills f
                 JOIN orders.fill_posting_outbox ob ON ob.fill_id = f.fill_id
                 WHERE (f.maker_order_id = m.order_id OR f.taker_order_id = m.order_id)
                   AND ob.status <> 'POSTED')
             ORDER BY m.updated_at
             LIMIT 50",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(error = %error, "margin release scan failed");
                continue;
            }
        };
        for row in rows {
            let order_id: String = row.get("order_id");
            let result = risk
                .clone()
                .release_order(ReleaseOrderRequest {
                    user_id: row.get("user_id"),
                    order_id: order_id.clone(),
                    remaining_count: 0,
                    idempotency_key: format!("order:{order_id}:margin-release"),
                    global_seq: row.get::<i64, _>("last_seq") as u64,
                    reason: "TERMINAL".to_owned(),
                })
                .await;
            match result {
                Ok(response) if response.get_ref().approved => {}
                Ok(response) => {
                    tracing::warn!(order_id = %order_id, code = %response.get_ref().reject_code, "margin release refused");
                }
                Err(error) => {
                    tracing::warn!(order_id = %order_id, error = %error, "margin release deferred");
                }
            }
        }
    }
}

async fn run_fill_posting_worker(
    pool: PgPool,
    ledger: LedgerClient<Channel>,
    refdata: RefDataClient<Channel>,
    risk: RiskClient<Channel>,
    portfolio_enabled: bool,
) {
    loop {
        let rows = match sqlx::query(
            &format!("{FILL_POSTING_SELECT} WHERE o.status='PENDING' AND o.next_attempt_at <= now() ORDER BY f.global_seq ASC LIMIT 100"),
        )
        .fetch_all(&pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(error = %error, "fill posting outbox read failed");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        if rows.is_empty() {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        for row in rows {
            let fill_id: String = row.get("fill_id");
            let result = post_fill(&pool, &ledger, &refdata, &risk, portfolio_enabled, &row).await;
            match result {
                Ok(()) => {
                    let _ = sqlx::query("UPDATE orders.fills SET posted=true WHERE fill_id=$1")
                        .bind(&fill_id)
                        .execute(&pool)
                        .await;
                    let _ = sqlx::query("UPDATE orders.fill_posting_outbox SET status='POSTED', attempts=attempts+1, posted_at=now() WHERE fill_id=$1")
                        .bind(&fill_id)
                        .execute(&pool)
                        .await;
                    let maker_order_id: String = row.get("maker_order_id");
                    let taker_order_id: String = row.get("taker_order_id");
                    for order_id in [maker_order_id, taker_order_id] {
                        if let Err(error) =
                            release_order_remainder(&pool, &ledger, &refdata, &order_id).await
                        {
                            tracing::warn!(order_id = %order_id, error = %error, "terminal order remainder release deferred");
                        }
                    }
                }
                Err(error) => {
                    let terminal = is_terminal_fill_posting_error(&error);
                    if terminal {
                        tracing::error!(fill_id = %fill_id, error = %error, "fill ledger posting marked terminally failed");
                    } else {
                        tracing::warn!(fill_id = %fill_id, error = %error, "fill ledger posting deferred");
                    }
                    let _ = sqlx::query("UPDATE orders.fill_posting_outbox SET status=CASE WHEN $3 THEN 'FAILED' ELSE status END, attempts=attempts+1, last_error=$2, next_attempt_at=CASE WHEN $3 THEN now() ELSE now()+interval '2 seconds' END WHERE fill_id=$1")
                        .bind(&fill_id)
                        .bind(error.to_string())
                        .bind(terminal)
                        .execute(&pool)
                        .await;
                }
            }
        }
    }
}

fn is_terminal_fill_posting_error(error: &Status) -> bool {
    // An escrow or cash account that would go negative needs an operator,
    // not a retry.
    error.message().contains("hold is not active") || error.message().contains("insufficient funds")
}

async fn post_fill(
    pool: &PgPool,
    ledger: &LedgerClient<Channel>,
    refdata: &RefDataClient<Channel>,
    risk: &RiskClient<Channel>,
    portfolio_enabled: bool,
    row: &sqlx::postgres::PgRow,
) -> Result<(), Status> {
    let fill_id: String = row.get("fill_id");
    let ticker: String = row.get("ticker");
    let contract = tokio::time::timeout(
        Duration::from_secs(3),
        refdata
            .clone()
            .get_contract(sarvex_contracts::sarvex::v1::GetContractRequest {
                ticker: ticker.clone(),
            }),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("refdata contract lookup timed out"))?
    .map_err(internal)?
    .into_inner();
    if portfolio_enabled && event_flags(pool, &ticker).await?.0 {
        // Cross margin: risk-svc moves the premium and re-margins both parties atomically.
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            risk.clone().apply_fill(ApplyFillRequest {
                fill_id: fill_id.clone(),
                global_seq: row.get::<i64, _>("global_seq") as u64,
                ticker: ticker.clone(),
                maker_user_id: row.get("maker_user_id"),
                maker_order_id: row.get("maker_order_id"),
                taker_user_id: row.get("taker_user_id"),
                taker_order_id: row.get("taker_order_id"),
                maker_side: row.get("maker_side"),
                maker_action: row.get("maker_action"),
                taker_side: row.get("taker_side"),
                taker_action: row.get("taker_action"),
                price_ticks: row.get("price_ticks"),
                count: row.get("count"),
            }),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("risk-svc fill application timed out"))?
        .map_err(internal)?;
        let _ = response;
        // Fees are the same on both paths; a margined order has no hold, so they come from cash.
        return posting::settle_fill_fees(pool, ledger, &contract, row).await;
    }
    posting::post_fill(pool, ledger, &contract, row).await?;
    posting::settle_fill_fees(pool, ledger, &contract, row).await
}

/// How much of a fill opened, by the order-time reservation. Live posting
/// splits from the fills themselves (`posting`); this older estimate is kept
/// for the backfill report, which compares the two.
async fn opening_fill_count(
    pool: &PgPool,
    order_id: &str,
    opening_reserved: i64,
    closing_reserved: i64,
    global_seq: i64,
    fill_count: i64,
) -> Result<i64, Status> {
    let prior: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(count),0)::BIGINT FROM orders.fills WHERE (maker_order_id=$1 OR taker_order_id=$1) AND global_seq < $2",
    )
    .bind(order_id)
    .bind(global_seq)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    let opening_before = prior.saturating_sub(closing_reserved).max(0);
    let opening_after = prior
        .saturating_add(fill_count)
        .saturating_sub(closing_reserved)
        .max(0);
    Ok(opening_after
        .saturating_sub(opening_before)
        .min(opening_reserved.saturating_sub(opening_before))
        .clamp(0, fill_count))
}

async fn commit_fill_hold(
    ledger: &LedgerClient<Channel>,
    fill_id: &str,
    party: &str,
    hold_id: &str,
    amount: i64,
    destination: &str,
) -> Result<(), Status> {
    let mut client = ledger.clone();
    tokio::time::timeout(
        Duration::from_secs(3),
        client.commit_hold(sarvex_contracts::sarvex::v1::CommitHoldRequest {
            idempotency_key: format!("fill:{fill_id}:{party}"),
            hold_id: hold_id.to_owned(),
            commit_amount_micro_usdc: amount,
            release_amount_micro_usdc: 0,
            destination_account_code: destination.to_owned(),
            reason_code: "FILL".to_owned(),
            additional_entries: Vec::new(),
        }),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("ledger fill posting timed out"))?
    .map_err(internal)?;
    Ok(())
}

fn fill_hold_amount(
    contract: &Contract,
    side: i32,
    action: i32,
    price: i64,
    count: i64,
) -> Result<i64, Status> {
    if price <= 0 || count <= 0 {
        return Err(Status::invalid_argument(
            "fill price and count must be positive",
        ));
    }
    let amount = if contract.kind == ContractKind::Binary as i32 {
        let risk_ticks = if action == sarvex_contracts::sarvex::v1::Action::Buy as i32 {
            price
        } else {
            contract.max_price_ticks - price + contract.min_price_ticks
        };
        risk_ticks
            .checked_mul(count)
            .and_then(|value| value.checked_mul(10_000))
    } else if contract.kind == ContractKind::Scalar as i32 {
        let is_long = signed_position_delta(side, action, 1) > 0;
        sarvex_domain::scalar_lock_micro(
            is_long,
            price,
            count,
            contract.lower_bound_ticks,
            contract.upper_bound_ticks,
            contract.tick_value_micro,
        )
        .ok()
    } else {
        None
    };
    amount
        .filter(|value| *value > 0)
        .ok_or_else(|| Status::failed_precondition("invalid fill hold amount"))
}

fn signed_position_delta(side: i32, action: i32, count: i64) -> i64 {
    let side_sign = if side == sarvex_contracts::sarvex::v1::Side::No as i32
        || side == sarvex_contracts::sarvex::v1::Side::Short as i32
    {
        -1
    } else {
        1
    };
    let action_sign = if action == sarvex_contracts::sarvex::v1::Action::Sell as i32 {
        -1
    } else {
        1
    };
    count.saturating_mul(side_sign * action_sign)
}

async fn release_order_remainder(
    pool: &PgPool,
    ledger: &LedgerClient<Channel>,
    _refdata: &RefDataClient<Channel>,
    order_id: &str,
) -> Result<(), Status> {
    let order = sqlx::query("SELECT status, ticker, hold_id, hold_amount_micro_usdc, opening_qty_reserved, closing_qty_reserved FROM orders.orders WHERE order_id=$1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .map_err(internal)?;
    let Some(order) = order else { return Ok(()) };
    let status: String = order.get("status");
    if !matches!(status.as_str(), "FILLED" | "CANCELLED" | "EXPIRED") {
        return Ok(());
    }
    let hold_id: Option<String> = order.get("hold_id");
    let Some(hold_id) = hold_id.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    // Release only once every fill of the order has been posted: posting
    // decides from the fills how much of the hold each one used.
    let unposted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM orders.fills f JOIN orders.fill_posting_outbox o ON o.fill_id = f.fill_id \
         WHERE (f.maker_order_id = $1 OR f.taker_order_id = $1) AND o.status <> 'POSTED')",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    if unposted {
        return Ok(());
    }
    let release: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT amount_micro_usdc - committed_micro_usdc - released_micro_usdc FROM ledger.holds WHERE hold_id = $1 AND status = 'ACTIVE'), 0)::BIGINT",
    )
    .bind(&hold_id)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    if release <= 0 {
        return Ok(());
    }
    let mut client = ledger.clone();
    tokio::time::timeout(
        Duration::from_secs(3),
        client.release_hold(sarvex_contracts::sarvex::v1::ReleaseHoldRequest {
            idempotency_key: format!("order:{order_id}:hold-remainder-release"),
            hold_id,
            amount_micro_usdc: release,
            reason_code: "ORDER_TERMINAL_REMAINDER".to_owned(),
        }),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("ledger hold release timed out"))?
    .map_err(internal)?;
    Ok(())
}

async fn mark_event_failed(pool: &PgPool, event_id: &str, error: String) {
    let _ = sqlx::query("UPDATE orders.execution_event_outbox SET status='FAILED', attempts=attempts+1, last_error=$2 WHERE event_id=$1")
        .bind(event_id)
        .bind(error)
        .execute(pool)
        .await;
}

async fn update_order_fill(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    order_id: &str,
    count: i64,
    price: i64,
) -> Result<(), Status> {
    // A fill can race with a cancel request. Allocate the new fill against
    // cancelled/expired remainder first so the lifecycle counters remain
    // consistent instead of leaving the order stuck in PENDING after a 502.
    sqlx::query(
        "WITH delta AS (
           SELECT order_id, count, filled_count, cancelled_count, expired_count,
                  LEAST(GREATEST(count - filled_count, 0), $1::BIGINT) AS applied_fill
           FROM orders.orders
           WHERE order_id=$3
         ), allocated AS (
           SELECT *,
                  LEAST(cancelled_count, applied_fill) AS cancelled_fill,
                  LEAST(
                    expired_count,
                    GREATEST(applied_fill - LEAST(cancelled_count, applied_fill), 0)
                  ) AS expired_fill
           FROM delta
         )
         UPDATE orders.orders AS orders
         SET filled_count=allocated.filled_count + allocated.applied_fill,
             cancelled_count=orders.cancelled_count - allocated.cancelled_fill,
             expired_count=orders.expired_count - allocated.expired_fill,
             avg_fill_price_ticks=CASE
               WHEN allocated.filled_count + allocated.applied_fill > 0 THEN
                 ((orders.avg_fill_price_ticks * allocated.filled_count) +
                  (allocated.applied_fill * $2)) /
                 (allocated.filled_count + allocated.applied_fill)
               ELSE 0
             END,
             status=CASE
               WHEN allocated.filled_count + allocated.applied_fill >= allocated.count THEN 'FILLED'
               WHEN allocated.filled_count + allocated.applied_fill > 0 THEN 'PARTIAL'
               ELSE orders.status
             END,
             updated_at=now()
         FROM allocated
         WHERE orders.order_id=allocated.order_id",
    )
    .bind(count)
    .bind(price)
    .bind(order_id)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

fn order_from_row(row: &sqlx::postgres::PgRow) -> Order {
    let count: i64 = row.get("count");
    let filled_count: i64 = row.get("filled_count");
    let cancelled_count: i64 = row.get("cancelled_count");
    let expired_count: i64 = row.get("expired_count");
    Order {
        order_id: row.get("order_id"),
        client_order_id: row.get("client_order_id"),
        user_id: row.get("user_id"),
        ticker: row.get("ticker"),
        side: row.get("side"),
        action: row.get("action"),
        price_ticks: row.get("price_ticks"),
        count,
        filled_count,
        remaining_count: count
            .saturating_sub(filled_count)
            .saturating_sub(cancelled_count)
            .saturating_sub(expired_count),
        tif: row.get("tif"),
        post_only: row.get("post_only"),
        reduce_only: row.get("reduce_only"),
        stp: row.get("stp"),
        status: order_status_value(row.get::<String, _>("status").as_str()),
        created_at: Some(timestamp(row.get("created_at"))),
        updated_at: Some(timestamp(row.get("updated_at"))),
        expires_at: row
            .get::<Option<DateTime<Utc>>, _>("expires_at")
            .map(timestamp),
        hold_id: row.get::<Option<String>, _>("hold_id").unwrap_or_default(),
        avg_fill_price_ticks: row.get("avg_fill_price_ticks"),
        cancelled_count,
        expired_count,
    }
}

fn fill_record_from_row(row: &sqlx::postgres::PgRow) -> FillRecord {
    FillRecord {
        fill_id: row.get("fill_id"),
        ticker: row.get("ticker"),
        global_seq: row.get::<i64, _>("global_seq") as u64,
        contract_seq: row.get::<i64, _>("contract_seq") as u64,
        maker_order_id: row.get("maker_order_id"),
        taker_order_id: row.get("taker_order_id"),
        maker_user_id: row.get("maker_user_id"),
        taker_user_id: row.get("taker_user_id"),
        maker_hold_id: row
            .get::<Option<String>, _>("maker_hold_id")
            .unwrap_or_default(),
        taker_hold_id: row
            .get::<Option<String>, _>("taker_hold_id")
            .unwrap_or_default(),
        maker_side: row.get("maker_side"),
        maker_action: row.get("maker_action"),
        taker_side: row.get("taker_side"),
        taker_action: row.get("taker_action"),
        price_ticks: row.get("price_ticks"),
        count: row.get("count"),
        aggressor_side: row.get("aggressor_side"),
        maker_fee_micro_usdc: row.get("maker_fee_micro_usdc"),
        taker_fee_micro_usdc: row.get("taker_fee_micro_usdc"),
        ts: Some(timestamp(row.get("created_at"))),
    }
}

/// Fee reserved in an order's hold at the current schedule (see `sarvex_domain::fees`).
/// Binary: the fee on the opening cost the hold covers (`opening_cost_micro`). Futures: the
/// fee on the worst notional the order could trade. `price_ticks` is the YES/LONG-book price.
fn order_fee_reserve(
    contract: &sarvex_contracts::sarvex::v1::Contract,
    action: i32,
    price_ticks: i64,
    count: i64,
    opening_cost_micro: i64,
) -> i64 {
    let schedule = sarvex_domain::fees::FeeSchedule::current();
    if contract.kind == ContractKind::Binary as i32 {
        return sarvex_domain::fees::binary_fee_reserve_micro(&schedule, opening_cost_micro);
    }
    sarvex_domain::fees::order_fee_reserve_micro(
        &schedule,
        false,
        action == sarvex_contracts::sarvex::v1::Action::Buy as i32,
        price_ticks,
        contract.max_price_ticks,
        count,
        contract.tick_value_micro,
    )
}

/// Notional an order counts for against a key's caps: the amount at risk, as the hold is
/// sized. Returns `(notional_micro, is_binary)`.
fn key_order_notional(
    contract: &sarvex_contracts::sarvex::v1::Contract,
    action: i32,
    price_ticks: i64,
    count: i64,
) -> (i64, bool) {
    let is_binary = contract.kind == ContractKind::Binary as i32;
    let risk_ticks = if is_binary && action != sarvex_contracts::sarvex::v1::Action::Buy as i32 {
        contract.max_price_ticks - price_ticks + contract.min_price_ticks
    } else {
        price_ticks
    };
    (
        sarvex_domain::fees::trade_notional_micro(is_binary, risk_ticks, count, contract.tick_value_micro),
        is_binary,
    )
}

fn validate_submit(request: &SubmitOrderRequest) -> Result<(), Status> {
    for (value, name) in [
        (&request.user_id, "user_id"),
        (&request.client_order_id, "client_order_id"),
        (&request.ticker, "ticker"),
        (&request.idempotency_key, "idempotency_key"),
    ] {
        if value.trim().is_empty() {
            return Err(Status::invalid_argument(format!("{name} is required")));
        }
    }
    if request.count <= 0 || request.price_ticks <= 0 {
        return Err(Status::invalid_argument(
            "price_ticks and count must be positive",
        ));
    }
    if request.side == 0 || request.action == 0 {
        return Err(Status::invalid_argument("side and action are required"));
    }
    Ok(())
}

fn status_name(status: i32) -> Result<&'static str, Status> {
    Ok(
        match OrderStatus::try_from(status).unwrap_or(OrderStatus::Unspecified) {
            OrderStatus::Pending => "PENDING",
            OrderStatus::Open => "OPEN",
            OrderStatus::Partial => "PARTIAL",
            OrderStatus::Filled => "FILLED",
            OrderStatus::Cancelled => "CANCELLED",
            OrderStatus::Rejected => "REJECTED",
            OrderStatus::Expired => "EXPIRED",
            OrderStatus::Unspecified => {
                return Err(Status::invalid_argument("invalid order status"))
            }
        },
    )
}
fn order_status_value(value: &str) -> i32 {
    match value {
        "PENDING" => OrderStatus::Pending as i32,
        "OPEN" => OrderStatus::Open as i32,
        "PARTIAL" => OrderStatus::Partial as i32,
        "FILLED" => OrderStatus::Filled as i32,
        "CANCELLED" => OrderStatus::Cancelled as i32,
        "REJECTED" => OrderStatus::Rejected as i32,
        "EXPIRED" => OrderStatus::Expired as i32,
        _ => OrderStatus::Unspecified as i32,
    }
}
fn timestamp(value: DateTime<Utc>) -> Timestamp {
    Timestamp {
        seconds: value.timestamp(),
        nanos: value.timestamp_subsec_nanos() as i32,
    }
}
fn timestamp_to_datetime(value: &Timestamp) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(value.seconds, value.nanos as u32)
}
fn upstream_code(code: tonic::Code) -> &'static str {
    match code {
        tonic::Code::NotFound => "UPSTREAM_NOT_FOUND",
        tonic::Code::InvalidArgument => "UPSTREAM_INVALID_ARGUMENT",
        tonic::Code::FailedPrecondition => "UPSTREAM_FAILED_PRECONDITION",
        tonic::Code::ResourceExhausted => "UPSTREAM_RESOURCE_EXHAUSTED",
        tonic::Code::DeadlineExceeded => "UPSTREAM_DEADLINE_EXCEEDED",
        tonic::Code::Unavailable => "UPSTREAM_UNAVAILABLE",
        _ => "UPSTREAM_ERROR",
    }
}

fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod e2e_it;
#[cfg(test)]
mod exchange_it;
#[cfg(test)]
mod fee_it;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_only_marks_orders_the_engine_removed() {
        assert_eq!(expiry_action(true), ExpiryAction::MarkExpired);
        assert_eq!(expiry_action(false), ExpiryAction::Retry);
        assert!(EXPIRY_RETRY_BACKOFF >= Duration::from_secs(5));
    }


    #[test]
    fn key_order_notional_matches_hold_sizing() {
        let binary = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Binary as i32,
            min_price_ticks: 1,
            max_price_ticks: 99,
            ..Default::default()
        };
        let buy = sarvex_contracts::sarvex::v1::Action::Buy as i32;
        let sell = sarvex_contracts::sarvex::v1::Action::Sell as i32;
        // Buying 10 YES at 51c risks 5.10 USDC; selling 10 at 51c risks the other 49c each.
        assert_eq!(key_order_notional(&binary, buy, 51, 10), (5_100_000, true));
        assert_eq!(key_order_notional(&binary, sell, 51, 10), (4_900_000, true));
        let futures = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Scalar as i32,
            tick_value_micro: 10_000,
            ..Default::default()
        };
        assert_eq!(key_order_notional(&futures, sell, 430, 2), (8_600_000, false));
    }


    #[test]
    fn closed_hold_fill_errors_are_terminal() {
        assert!(is_terminal_fill_posting_error(&Status::internal(
            "status: FailedPrecondition, message: hold is not active",
        )));
        assert!(!is_terminal_fill_posting_error(&Status::unavailable(
            "ledger temporarily unavailable",
        )));
    }
}
