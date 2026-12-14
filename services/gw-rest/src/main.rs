#![allow(clippy::result_large_err)]

use axum::{
    extract::{rejection::JsonRejection, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use prost_types::Timestamp;
use sarvex_auth::{
    generate_api_key, hash_password, verify_password, AuthMethod, AuthMode, Authenticator,
};
use sarvex_contracts::sarvex::v1::{
    get_order_request, ledger_client::LedgerClient, oracle_client::OracleClient,
    order_router_client::OrderRouterClient, position_client::PositionClient,
    ref_data_client::RefDataClient, rfq_service_client::RfqServiceClient, risk_client::RiskClient,
    settlement_client::SettlementClient, AcceptQuoteRequest, Action, Balance, BookSnapshot,
    CancelOrderRequest, CancelQuoteRequest, CancelRfqRequest, Contract, ContractKind,
    ContractState, CreateRfqRequest, Event, Fill, GetAccountHistoryRequest,
    GetAccountMarginRequest, GetBalanceRequest, GetContractRequest, GetOpenInterestRequest,
    GetOrderRequest, GetPositionRequest, GetResolutionRequest, GetRfqRequest, GetSettlementRequest,
    GetUserLimitsRequest, ListContractsRequest, ListEventsRequest, ListFillsRequest,
    ListOrdersRequest, ListPositionsRequest, ListQuotesRequest, ListRfqsRequest, ListSeriesRequest, Order,
    OrderStatus, PreviewMarginRequest, Resolution, Rfq, RfqQuote, RfqQuoteStatus, RfqStatus,
    SelfTradePreventionType, Series, SettlementResult, Side, SubmitOrderRequest,
    SubmitQuoteRequest, TimeInForce, UserLimits,
};
use sarvex_db::connect;
use sarvex_me_client::{MeCoreClient, MeCoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{
    env,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};
use tonic::{
    transport::{Channel, Endpoint},
    Code,
};
mod account_controls;
mod admin_sync;
mod chart_math;
mod charts;
mod expansion;
mod notifications;
mod comms;
mod quotes;
mod rate_limit;
mod telemetry;
mod triggers;
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    auth: Arc<Authenticator>,
    pool: PgPool,
    refdata: RefDataClient<Channel>,
    orders: OrderRouterClient<Channel>,
    ledger: LedgerClient<Channel>,
    risk: RiskClient<Channel>,
    oracle: OracleClient<Channel>,
    settlement: SettlementClient<Channel>,
    positions: PositionClient<Channel>,
    rfq: RfqServiceClient<Channel>,
    me: MeCoreClient,
}

#[derive(Debug, Deserialize)]
struct MarketQuery {
    state: Option<String>,
    series_ticker: Option<String>,
    kind: Option<String>,
    event_ticker: Option<String>,
    underlying: Option<String>,
    category: Option<String>,
    expected_resolution_from: Option<String>,
    expected_resolution_to: Option<String>,
    limit: Option<i32>,
    cursor: Option<String>,
}
#[derive(Debug, Deserialize)]
struct DiscoveryQuery {
    series_ticker: Option<String>,
    expected_resolution_from: Option<String>,
    expected_resolution_to: Option<String>,
    limit: Option<i32>,
    cursor: Option<String>,
}
#[derive(Debug, Deserialize)]
struct LoginRequest {
    user_id: Option<String>,
    email: Option<String>,
    password: Option<String>,
}
#[derive(Debug, Deserialize)]
struct RegisterRequest {
    user_id: String,
    email: String,
    password: String,
    name: Option<String>,
}
#[derive(Debug, Deserialize)]
struct MarketRequestInput {
    question: String,
    kind: String,
    category: String,
    source: Option<String>,
}
#[derive(Debug, Deserialize)]
struct ApiKeyCreateRequest {
    name: String,
    scopes: Option<Vec<String>>,
    expires_at: Option<String>,
    /// Optional trading caps (see sarvex_domain::guards::KeyLimits).
    #[serde(default)]
    limits: Option<Value>,
}
#[derive(Debug, Deserialize, Serialize)]
struct OrderInput {
    client_order_id: String,
    ticker: String,
    side: String,
    action: String,
    #[serde(default)]
    order_type: Option<String>,
    #[serde(rename = "type", default)]
    type_alias: Option<String>,
    #[serde(default)]
    price_ticks: i64,
    #[serde(default)]
    count: i64,
    #[serde(default)]
    tif: String,
    #[serde(default)]
    post_only: bool,
    /// Absent means the type's default: false for ordinary orders, true for trigger orders.
    /// Serialised as a plain boolean so the request body hash of a retried order is stable.
    #[serde(default, serialize_with = "serialize_reduce_only")]
    reduce_only: Option<bool>,
    #[serde(default)]
    stp: String,
    expires_at: Option<String>,
    /// Price that arms a trigger order (STOP_MARKET, STOP_LIMIT, TAKE_PROFIT, TAKE_PROFIT_LIMIT).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_price_ticks: Option<i64>,
}

fn serialize_reduce_only<S: serde::Serializer>(value: &Option<bool>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_bool(value.unwrap_or(false))
}
#[derive(Debug, Deserialize, Serialize)]
struct DepositInput {
    amount_micro_usdc: Option<i64>,
    amount_usdc: Option<i64>,
    note: Option<String>,
}
#[derive(Debug, Deserialize)]
struct MarginPreviewInput {
    ticker: String,
    side: String,
    action: String,
    price_ticks: i64,
    count: i64,
}
#[derive(Debug, Deserialize)]
struct HistoryQuery {
    limit: Option<i32>,
    cursor: Option<String>,
}
#[derive(Debug, Deserialize)]
struct OrderQuery {
    ticker: Option<String>,
    status: Option<String>,
    limit: Option<i32>,
    cursor: Option<String>,
}
#[derive(Debug, Deserialize)]
struct PositionQuery {
    include_closed: Option<bool>,
    limit: Option<i32>,
    cursor: Option<String>,
}
#[derive(Debug, Deserialize, Serialize)]
struct RfqInput {
    client_rfq_id: String,
    ticker: String,
    side: String,
    action: String,
    requested_count: i64,
    expires_at: String,
}
#[derive(Debug, Deserialize, Serialize)]
struct RfqQuoteInput {
    quote_id: String,
    bid_price_ticks: i64,
    offer_price_ticks: i64,
    available_count: i64,
    expires_at: String,
}
#[derive(Debug, Deserialize)]
struct FillQuery {
    ticker: Option<String>,
    from_global_seq: Option<u64>,
    to_global_seq: Option<u64>,
    order_id: Option<String>,
    from_time: Option<String>,
    to_time: Option<String>,
    limit: Option<i32>,
    cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OrderBookQuery {
    depth: Option<i32>,
}

#[derive(Debug, Serialize)]
struct HealthItem {
    name: String,
    kind: String,
    status: String,
    message: String,
    target: String,
    latency_ms: u128,
    checked_at: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    sarvex_runtime::init_tracing("gw-rest");
    let pool = connect().await?;
    let auth = Arc::new(Authenticator::from_env()?);
    load_api_keys(&auth, &pool).await?;
    let state = AppState {
        auth,
        pool,
        refdata: RefDataClient::new(grpc_channel("REFDATA_ADDR", "http://127.0.0.1:50051")?),
        orders: OrderRouterClient::new(grpc_channel(
            "ORDER_ROUTER_ADDR",
            "http://127.0.0.1:50055",
        )?),
        ledger: LedgerClient::new(grpc_channel("LEDGER_ADDR", "http://127.0.0.1:50052")?),
        risk: RiskClient::new(grpc_channel("RISK_ADDR", "http://127.0.0.1:50053")?),
        oracle: OracleClient::new(grpc_channel("ORACLE_ADDR", "http://127.0.0.1:50057")?),
        settlement: SettlementClient::new(grpc_channel(
            "SETTLEMENT_ADDR",
            "http://127.0.0.1:50058",
        )?),
        positions: PositionClient::new(grpc_channel("POSITION_ADDR", "http://127.0.0.1:50056")?),
        rfq: RfqServiceClient::new(grpc_channel("RFQ_ADDR", "http://127.0.0.1:50059")?),
        me: MeCoreClient::connect_lazy(
            env::var("ME_CORE_ADDR").unwrap_or_else(|_| "http://127.0.0.1:50054".to_owned()),
            Duration::from_secs(2),
        )?,
    };
    tokio::spawn(triggers::run_trigger_engine(state.clone()));
    tokio::spawn(quotes::run_sampler(state.clone()));
    admin_sync::spawn(state.pool.clone(), state.auth.clone());
    let sync_auth = state.auth.clone();
    let port = env::var("HTTP_PORT").unwrap_or_else(|_| "18080".to_owned());
    let addr: SocketAddr = format!("0.0.0.0:{port}").parse()?;
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        .route("/v1/health/overview", get(health_overview))
        .route("/v1/auth/register", post(register))
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/google", post(google_login))
        .route("/v1/telemetry", post(telemetry::ingest))
        .route("/v1/account/profile", get(get_profile))
        .route(
            "/v1/market-requests",
            get(list_market_requests).post(create_market_request),
        )
        .route(
            "/v1/account/api-keys",
            get(list_api_keys).post(create_api_key),
        )
        .route(
            "/v1/account/api-keys/{key_id}",
            delete(revoke_api_key).post(revoke_api_key),
        )
        .route("/v1/markets", get(list_markets))
        .route("/v1/markets/{ticker}", get(get_market))
        .route("/v1/series", get(list_series))
        .route("/v1/events", get(list_events))
        .route("/v1/events/{event_ticker}", get(get_event))
        .route("/v1/events/{event_ticker}/resolution", get(get_resolution))
        .route("/v1/markets/{ticker}/orderbook", get(get_orderbook))
        .route("/v1/markets/{ticker}/fills", get(list_market_fills))
        .route("/v1/account/fills", get(list_account_fills))
        .route("/v1/account/limits", get(account_controls::get_limits).put(account_controls::put_limits))
        .route("/v1/account/portfolio", get(account_controls::get_portfolio))
        .route("/v1/account/notifications", get(notifications::list))
        .route("/v1/account/notifications/read", post(notifications::mark_read))
        .route("/v1/orders", get(list_orders).post(submit_order))
        .route("/v1/orders/{order_id}", get(get_order))
        .route("/v1/orders/{order_id}/cancel", post(cancel_order))
        .route("/v1/account/balance", get(get_balance))
        .route("/v1/account/risk", get(get_account_risk))
        .route("/v1/account/margin", get(get_account_margin))
        .route("/v1/account/margin/preview", post(preview_account_margin))
        .route("/v1/account/history", get(get_history))
        .route("/v1/positions", get(list_positions))
        .route("/v1/positions/{ticker}", get(get_position))
        .route("/v1/markets/{ticker}/open-interest", get(get_open_interest))
        .route("/v1/markets/{ticker}/settlement", get(get_settlement))
        .route("/v1/rfqs", get(list_rfqs).post(create_rfq))
        .route("/v1/rfqs/{rfq_id}", get(get_rfq))
        .route(
            "/v1/rfqs/{rfq_id}/quotes",
            get(list_rfq_quotes).post(submit_rfq_quote),
        )
        .route("/v1/rfqs/{rfq_id}/cancel", post(cancel_rfq))
        .route(
            "/v1/rfqs/{rfq_id}/quotes/{quote_id}/cancel",
            post(cancel_rfq_quote),
        )
        .route(
            "/v1/rfqs/{rfq_id}/quotes/{quote_id}/accept",
            post(accept_rfq_quote),
        )
        .route("/v1/demo/deposits/credit", post(demo_deposit))
        // ---- API expansion (API_EXPANSION_PLAN.md, Phase A) ----
        .route("/v1/time", get(expansion::get_time))
        .route("/v1/exchange/status", get(expansion::get_exchange_status))
        .route("/v1/exchange/schedule", get(expansion::get_exchange_schedule))
        .route("/v1/fees", get(expansion::get_fees))
        .route("/v1/account/fees", get(expansion::get_account_fees))
        .route("/v1/account/incentives", get(expansion::list_account_incentives))
        .route("/v1/account/settlements", get(expansion::list_account_settlements))
        .route("/v1/account/cancel-after", get(expansion::get_cancel_after).post(expansion::set_cancel_after))
        .route("/v1/account/api-keys/{key_id}/limits", axum::routing::patch(expansion::patch_api_key_limits))
        .route("/v1/orders/batch", post(expansion::batch_orders))
        .route("/v1/orders/cancel-batch", post(expansion::cancel_batch))
        .route("/v1/orders/cancel-all", post(expansion::cancel_all))
        .route("/v1/orders/{order_id}/amend", post(expansion::amend_order))
        .route("/v1/positions/{ticker}/close", post(expansion::close_position))
        .route("/v1/orderbooks", get(expansion::list_orderbooks))
        .route("/v1/account/activity", get(expansion::list_account_activity))
        .route("/v1/markets/stats", get(expansion::market_stats_many))
        .route("/v1/markets/{ticker}/stats", get(expansion::market_stats_one))
        .route("/v1/markets/{ticker}/trades", get(expansion::list_market_trades))
        .route("/v1/markets/{ticker}/candles", get(expansion::list_candles))
        .route("/v1/markets/{ticker}/flow", get(charts::market_flow))
        .route("/v1/markets/{ticker}/quotes", get(quotes::market_quotes))
        .route("/v1/announcements", get(comms::list_announcements))
        .route("/v1/announcements/read", post(comms::mark_read))
        .route("/v1/announcements/{announcement_id}", get(comms::get_announcement))
        .route("/v1/polls", get(comms::list_polls))
        .route("/v1/polls/{poll_id}", get(comms::get_poll))
        .route("/v1/polls/{poll_id}/vote", post(comms::vote).delete(comms::unvote))
        .route("/v1/events/{event_ticker}/implied", get(charts::event_implied))
        .route("/v1/events/{event_ticker}/implied/history", get(charts::event_implied_history))
        .route("/v1/series/{series_ticker}/curve", get(charts::series_curve))
        .route_layer(axum::middleware::from_fn(sarvex_runtime::metrics::http_metrics))
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(
            rate_limit::RateLimiter::from_env(),
            rate_limit::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            sync_auth,
            admin_sync::middleware,
        ))
        .layer(axum::extract::DefaultBodyLimit::max(
            env::var("MAX_BODY_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(256 * 1024),
        ))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn grpc_channel(name: &str, default: &str) -> anyhow::Result<Channel> {
    Ok(
        Endpoint::from_shared(env::var(name).unwrap_or_else(|_| default.to_owned()))?
            .connect_lazy(),
    )
}
async fn healthz() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({"status":"ok","service":"gw-rest"})),
    )
}
async fn readyz() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({"status":"ready","service":"gw-rest"})),
    )
}

async fn health_overview() -> impl IntoResponse {
    let checked_at = Utc::now().to_rfc3339();
    let mut items = vec![HealthItem {
        name: "gw-rest".to_owned(),
        kind: "backend".to_owned(),
        status: "running".to_owned(),
        message: "ready".to_owned(),
        target: "self".to_owned(),
        latency_ms: 0,
        checked_at: checked_at.clone(),
    }];

    let targets = [
        ("postgres", "infrastructure", "postgres:5432"),
        ("nats", "infrastructure", "nats:4222"),
        ("refdata-svc", "backend", "refdata-svc:8080"),
        ("ledger-svc", "backend", "ledger-svc:8081"),
        ("risk-svc", "backend", "risk-svc:8082"),
        ("me-core", "backend", "me-core:50054"),
        ("order-router", "backend", "order-router:8085"),
        ("position-svc", "backend", "position-svc:8086"),
        ("marketdata-svc", "backend", "marketdata-svc:8087"),
        ("rfq-svc", "backend", "rfq-svc:8091"),
        ("oracle-svc", "backend", "oracle-svc:8088"),
        ("settlement-svc", "backend", "settlement-svc:8089"),
        ("gw-ws", "backend", "gw-ws:8082"),
        ("trade-bots", "backend", "trade-bots:8090"),
    ];
    // The trigger engine runs inside this gateway; a stalled engine means stops are not firing.
    let (trigger_engine_ok, trigger_engine_message) = triggers::heartbeat_now();
    items.push(HealthItem {
        name: "trigger-engine".to_owned(),
        kind: "backend".to_owned(),
        status: if trigger_engine_ok { "running" } else { "not_running" }.to_owned(),
        message: trigger_engine_message,
        target: "gw-rest".to_owned(),
        latency_ms: 0,
        checked_at: checked_at.clone(),
    });
    let mut checks = JoinSet::new();
    for (name, kind, target) in targets {
        checks.spawn(probe_health(
            name.to_owned(),
            kind.to_owned(),
            target.to_owned(),
            checked_at.clone(),
        ));
    }
    while let Some(result) = checks.join_next().await {
        if let Ok(item) = result {
            items.push(item);
        }
    }
    items.sort_by(|left, right| left.name.cmp(&right.name));
    let running = items.iter().filter(|item| item.status == "running").count();
    Json(json!({
        "generated_at": Utc::now().to_rfc3339(),
        "summary": {
            "running": running,
            "total": items.len(),
            "not_running": items.len() - running,
        },
        "items": items,
    }))
}

async fn probe_health(
    name: String,
    kind: String,
    target: String,
    checked_at: String,
) -> HealthItem {
    let started = Instant::now();
    let (status, message) =
        match timeout(Duration::from_millis(700), TcpStream::connect(&target)).await {
            Ok(Ok(_)) => ("running".to_owned(), "tcp reachable".to_owned()),
            Ok(Err(error)) => ("not_running".to_owned(), error.to_string()),
            Err(_) => ("not_running".to_owned(), "connection timed out".to_owned()),
        };
    HealthItem {
        name,
        kind,
        status,
        message,
        target,
        latency_ms: started.elapsed().as_millis(),
        checked_at,
    }
}
async fn metrics(State(state): State<AppState>) -> Response {
    let mut body = sarvex_runtime::metrics::render("gw-rest");
    let pool = &state.pool;
    sarvex_runtime::metrics::gauge(&mut body, "sarvex_db_pool_connections", "Open database connections.", "service=\"gw-rest\"", pool.size());
    sarvex_runtime::metrics::gauge(&mut body, "sarvex_db_pool_idle_connections", "Idle database connections.", "service=\"gw-rest\"", pool.num_idle());
    // Alert when this is above 5 (or when the series is -1: the engine has never completed a pass).
    let age = triggers::heartbeat_age_ms().map(|ms| ms as f64 / 1000.0).unwrap_or(-1.0);
    sarvex_runtime::metrics::gauge(&mut body, "sarvex_trigger_engine_last_pass_age_seconds", "Seconds since the trigger engine last completed a pass (-1 = never).", "service=\"gw-rest\"", format!("{age:.3}"));
    sarvex_runtime::metrics::gauge(&mut body, "sarvex_trigger_engine_up", "1 when the trigger engine completed a pass in the last 5 seconds.", "service=\"gw-rest\"", u8::from(triggers::heartbeat_now().0));
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

async fn register(State(state): State<AppState>, headers: HeaderMap, Json(input): Json<RegisterRequest>) -> Response {
    let user_id = input.user_id.trim().to_owned();
    let email = input.email.trim().to_owned();
    let email_normalized = email.to_ascii_lowercase();
    let requested_name = input.name.as_deref().unwrap_or_default().trim();
    if !valid_user_id(&user_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "user_id must be 3-32 characters using letters, numbers, '_' or '-'",
        );
    }
    if !valid_email(&email_normalized) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "a valid email is required",
        );
    }
    if input.password.len() < 10 || input.password.len() > 128 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "password must be 10-128 characters",
        );
    }
    if requested_name.len() > 80 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "name must be at most 80 characters",
        );
    }
    let display_name = if requested_name.is_empty() {
        user_id.clone()
    } else {
        requested_name.to_owned()
    };
    let password_hash = match hash_password(&input.password) {
        Ok(value) => value,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "AUTH_ERROR",
                &error.to_string(),
            )
        }
    };
    let mut tx = match state.pool.begin().await {
        Ok(value) => value,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DATABASE_ERROR",
                &error.to_string(),
            )
        }
    };
    let subject_id = match sqlx::query_scalar::<_, uuid::Uuid>("INSERT INTO auth.users (user_id, email, email_normalized, display_name) VALUES ($1,$2,$3,$4) RETURNING subject_id")
        .bind(&user_id).bind(&email).bind(&email_normalized).bind(&display_name).fetch_one(&mut *tx).await {
        Ok(value) => value,
        Err(error) if is_unique_violation(&error) => return error_response(StatusCode::CONFLICT, "ALREADY_EXISTS", "user_id or email is already registered"),
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
    };
    if let Err(error) =
        sqlx::query("INSERT INTO auth.credentials (subject_id, password_hash) VALUES ($1,$2)")
            .bind(subject_id)
            .bind(&password_hash)
            .execute(&mut *tx)
            .await
    {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        );
    }
    if let Err(error) = sqlx::query(
        "INSERT INTO risk.user_limits (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(&user_id)
    .execute(&mut *tx)
    .await
    {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        );
    }
    for code in [
        format!("LIAB:USER:{user_id}:CASH"),
        format!("LIAB:USER:{user_id}:HOLDS"),
    ] {
        if let Err(error) = sqlx::query("INSERT INTO ledger.accounts (account_code, account_type, currency, user_id) VALUES ($1,'LIABILITY','USDC',$2) ON CONFLICT (account_code) DO NOTHING")
            .bind(code).bind(&user_id).execute(&mut *tx).await {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string());
        }
    }
    if let Err(error) = sqlx::query("INSERT INTO auth.audit_events (subject_id, user_id, event_type) VALUES ($1,$2,'USER_REGISTERED')")
        .bind(subject_id).bind(&user_id).execute(&mut *tx).await {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string());
    }
    if let Err(error) = tx.commit().await {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        );
    }
    admin_sync::record_location(&state.pool, &user_id, admin_sync::trusted_ip(&headers), admin_sync::edge_country(&headers), true);
    let scopes = default_jwt_scopes();
    match state.auth.issue_with_scopes(&user_id, "trader", &scopes) {
        Ok(token) => {
            Json(json!({"token":token,"token_type":"Bearer","user_id":user_id,"name":display_name,"email":email}))
                .into_response()
        }
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "AUTH_ERROR",
            &error.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct GoogleLoginRequest {
    credential: String,
}

/// Checks the claims Google returns for an ID token. Returns (email, name).
fn check_google_claims(claims: &Value, client_id: &str, now_secs: i64) -> Result<(String, String), &'static str> {
    let text = |key: &str| claims.get(key).and_then(Value::as_str).unwrap_or_default();
    if client_id.is_empty() || text("aud") != client_id {
        return Err("token was not issued for this app");
    }
    if text("iss") != "accounts.google.com" && text("iss") != "https://accounts.google.com" {
        return Err("token was not issued by Google");
    }
    if text("exp").parse::<i64>().map_or(true, |exp| exp <= now_secs) {
        return Err("token has expired");
    }
    let verified = claims.get("email_verified").map_or(false, |v| v.as_bool() == Some(true) || v.as_str() == Some("true"));
    let email = text("email").trim().to_ascii_lowercase();
    if !verified || !valid_email(&email) {
        return Err("Google account email is not verified");
    }
    Ok((email, text("name").trim().chars().take(80).collect()))
}

async fn google_login(State(state): State<AppState>, headers: HeaderMap, Json(input): Json<GoogleLoginRequest>) -> Response {
    let client_id = std::env::var("GOOGLE_CLIENT_ID").unwrap_or_default();
    if client_id.is_empty() {
        return error_response(StatusCode::NOT_IMPLEMENTED, "NOT_CONFIGURED", "Google sign-in is not enabled");
    }
    if input.credential.is_empty() || input.credential.len() > 4096 {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "credential is required");
    }
    // Google validates the signature and expiry; we then check audience, issuer and email.
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(8)).build() {
        Ok(value) => value,
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "AUTH_ERROR", &error.to_string()),
    };
    let claims = match client.get("https://oauth2.googleapis.com/tokeninfo").query(&[("id_token", input.credential.as_str())]).send().await {
        Ok(response) if response.status().is_success() => match response.json::<Value>().await {
            Ok(value) => value,
            Err(_) => return error_response(StatusCode::BAD_GATEWAY, "AUTH_ERROR", "Google returned an unreadable response"),
        },
        Ok(_) => return error_response(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", "invalid Google credential"),
        Err(_) => return error_response(StatusCode::BAD_GATEWAY, "AUTH_ERROR", "could not reach Google"),
    };
    let (email, google_name) = match check_google_claims(&claims, &client_id, Utc::now().timestamp()) {
        Ok(value) => value,
        Err(message) => return error_response(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", message),
    };

    let existing = match sqlx::query("SELECT subject_id, user_id, display_name, email, status FROM auth.users WHERE email_normalized=$1")
        .bind(&email).fetch_optional(&state.pool).await {
        Ok(value) => value,
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
    };
    let (user_id, display_name, stored_email, subject_id, created) = if let Some(row) = existing {
        if row.get::<String, _>("status") != "ACTIVE" {
            return error_response(StatusCode::FORBIDDEN, "ACCOUNT_INACTIVE", "account is not active");
        }
        (row.get::<String, _>("user_id"), row.get::<String, _>("display_name"), row.get::<String, _>("email"), row.get::<Uuid, _>("subject_id"), false)
    } else {
        // New account: random public id (the email must never leak into user_id) and
        // a random password nobody knows, so only Google can log in until one is set.
        let user_id = format!("g_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let display_name = if google_name.is_empty() { user_id.clone() } else { google_name };
        let password_hash = match hash_password(&Uuid::new_v4().to_string()) {
            Ok(value) => value,
            Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "AUTH_ERROR", &error.to_string()),
        };
        let mut tx = match state.pool.begin().await {
            Ok(value) => value,
            Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
        };
        let subject_id = match sqlx::query_scalar::<_, Uuid>("INSERT INTO auth.users (user_id, email, email_normalized, display_name) VALUES ($1,$2,$2,$3) RETURNING subject_id")
            .bind(&user_id).bind(&email).bind(&display_name).fetch_one(&mut *tx).await {
            Ok(value) => value,
            Err(error) if is_unique_violation(&error) => return error_response(StatusCode::CONFLICT, "ALREADY_EXISTS", "account already exists, try again"),
            Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
        };
        let mut statements = vec![
            sqlx::query("INSERT INTO auth.credentials (subject_id, password_hash) VALUES ($1,$2)").bind(subject_id).bind(password_hash),
            sqlx::query("INSERT INTO risk.user_limits (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING").bind(user_id.clone()),
        ];
        for code in [format!("LIAB:USER:{user_id}:CASH"), format!("LIAB:USER:{user_id}:HOLDS")] {
            statements.push(sqlx::query("INSERT INTO ledger.accounts (account_code, account_type, currency, user_id) VALUES ($1,'LIABILITY','USDC',$2) ON CONFLICT (account_code) DO NOTHING").bind(code).bind(user_id.clone()));
        }
        statements.push(sqlx::query("INSERT INTO auth.audit_events (subject_id, user_id, event_type) VALUES ($1,$2,'USER_REGISTERED')").bind(subject_id).bind(user_id.clone()));
        for statement in statements {
            if let Err(error) = statement.execute(&mut *tx).await {
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string());
            }
        }
        if let Err(error) = tx.commit().await {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string());
        }
        (user_id, display_name, email.clone(), subject_id, true)
    };
    admin_sync::record_location(&state.pool, &user_id, admin_sync::trusted_ip(&headers), admin_sync::edge_country(&headers), created);
    if !created {
        admin_sync::audit(
            &state.pool,
            admin_sync::AuditEvent {
                subject_id: Some(subject_id),
                user_id: user_id.clone(),
                event_type: "USER_LOGIN",
                key_id: None,
                ip: admin_sync::trusted_ip(&headers),
                user_agent: admin_sync::user_agent(&headers),
                metadata: json!({"method":"google"}),
            },
        );
    }
    match state.auth.issue_with_scopes(&user_id, "trader", &default_jwt_scopes()) {
        Ok(token) => Json(json!({"token":token,"token_type":"Bearer","user_id":user_id,"name":display_name,"email":stored_email,"created":created})).into_response(),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "AUTH_ERROR", &error.to_string()),
    }
}

async fn login(State(state): State<AppState>, headers: HeaderMap, Json(input): Json<LoginRequest>) -> Response {
    let identifier = input
        .user_id
        .as_deref()
        .or(input.email.as_deref())
        .unwrap_or_default()
        .trim();
    if identifier.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "user_id or email is required",
        );
    }
    if state.auth.mode() == AuthMode::Demo {
        // Demo bots intentionally omit a password and use ephemeral identities.
        // Interactive logins must resolve a real account and verify its password
        // before issuing a token, so failures stay inside the login window.
        if input.password.is_none() && !identifier.starts_with("u_bot_") {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "UNAUTHENTICATED",
                "invalid credentials",
            );
        }
        if input.password.is_some() {
            let normalized = identifier.to_ascii_lowercase();
            let row = match sqlx::query(
                "SELECT u.subject_id, u.user_id, u.display_name, u.email, u.status, c.password_hash FROM auth.users u JOIN auth.credentials c ON c.subject_id=u.subject_id WHERE u.user_id=$1 OR u.email_normalized=$2",
            )
            .bind(identifier)
            .bind(&normalized)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(Some(value)) => value,
                Ok(None) => {
                    return error_response(
                        StatusCode::UNAUTHORIZED,
                        "UNAUTHENTICATED",
                        "invalid credentials",
                    )
                }
                Err(error) => {
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "DATABASE_ERROR",
                        &error.to_string(),
                    )
                }
            };
            let status: String = row.get("status");
            if status != "ACTIVE" {
                return error_response(
                    StatusCode::FORBIDDEN,
                    "ACCOUNT_INACTIVE",
                    "account is not active",
                );
            }
            let password = input.password.as_deref().unwrap_or_default();
            if verify_password(password, row.get::<String, _>("password_hash").as_str()).is_err() {
                log_login(&state, &headers, &row, false);
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "UNAUTHENTICATED",
                    "invalid credentials",
                );
            }
            let user_id: String = row.get("user_id");
            log_login(&state, &headers, &row, true);
            return match state.auth.issue(&user_id, "trader") {
                Ok(token) => Json(json!({
                    "token": token,
                    "token_type": "Bearer",
                    "user_id": user_id,
                    "name": row.get::<String, _>("display_name"),
                    "email": row.get::<String, _>("email"),
                }))
                .into_response(),
                Err(error) => error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "AUTH_ERROR",
                    &error.to_string(),
                ),
            };
        }
        return match state.auth.issue(identifier, "trader") {
            Ok(token) => Json(json!({"token":token,"token_type":"Bearer","user_id":identifier}))
                .into_response(),
            Err(error) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "AUTH_ERROR",
                &error.to_string(),
            ),
        };
    }
    let normalized = identifier.to_ascii_lowercase();
    let row = match sqlx::query("SELECT u.subject_id, u.user_id, u.display_name, u.email, u.status, c.password_hash FROM auth.users u JOIN auth.credentials c ON c.subject_id=u.subject_id WHERE u.user_id=$1 OR u.email_normalized=$2")
        .bind(identifier).bind(&normalized).fetch_optional(&state.pool).await {
        Ok(Some(value)) => value,
        Ok(None) => return error_response(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", "invalid credentials"),
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
    };
    let status: String = row.get("status");
    if status != "ACTIVE" {
        return error_response(
            StatusCode::FORBIDDEN,
            "ACCOUNT_INACTIVE",
            "account is not active",
        );
    }
    let password = input.password.as_deref().unwrap_or_default();
    if verify_password(password, row.get::<String, _>("password_hash").as_str()).is_err() {
        log_login(&state, &headers, &row, false);
        return error_response(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "invalid credentials",
        );
    }
    let user_id: String = row.get("user_id");
    log_login(&state, &headers, &row, true);
    match state.auth.issue_with_scopes(&user_id, "trader", &default_jwt_scopes()) {
        Ok(token) => Json(json!({"token":token,"token_type":"Bearer","user_id":user_id,"name":row.get::<String, _>("display_name"),"email":row.get::<String, _>("email")})).into_response(),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "AUTH_ERROR", &error.to_string()),
    }
}

/// Records a sign-in (or a wrong password for an existing account) and where it came from, off the
/// request path so login latency does not change. Unknown emails write nothing: there is no user to attach to.
fn log_login(state: &AppState, headers: &HeaderMap, row: &sqlx::postgres::PgRow, ok: bool) {
    let user_id: String = row.get("user_id");
    let ip = admin_sync::trusted_ip(headers);
    admin_sync::audit(
        &state.pool,
        admin_sync::AuditEvent {
            subject_id: row.try_get::<Uuid, _>("subject_id").ok(),
            user_id: user_id.clone(),
            event_type: if ok { "USER_LOGIN" } else { "LOGIN_FAILED" },
            key_id: None,
            ip: ip.clone(),
            user_agent: admin_sync::user_agent(headers),
            metadata: json!({}),
        },
    );
    if ok {
        admin_sync::record_location(&state.pool, &user_id, ip, admin_sync::edge_country(headers), false);
    }
}

async fn get_profile(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match sqlx::query(
        "SELECT user_id, display_name, email, status, created_at FROM auth.users WHERE user_id=$1",
    )
    .bind(&principal.user_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => Json(json!({
            "user_id": row.get::<String, _>("user_id"),
            "name": row.get::<String, _>("display_name"),
            "email": row.get::<String, _>("email"),
            "status": row.get::<String, _>("status"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
            "password": { "configured": true, "returned": false },
        }))
        .into_response(),
        Ok(None) => error_response(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "user account not found",
        ),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        ),
    }
}

const MARKET_REQUEST_CATEGORIES: [&str; 6] = [
    "Economics",
    "Finance",
    "Crypto",
    "Commodities",
    "Climate",
    "Geopolitics / Shipping",
];
const MARKET_REQUESTS_PER_DAY: i64 = 20;

fn market_request_json(row: &sqlx::postgres::PgRow) -> serde_json::Value {
    json!({
        "request_id": row.get::<i64, _>("request_id"),
        "ref": format!("R-{:04}", row.get::<i64, _>("request_id")),
        "question": row.get::<String, _>("question"),
        "kind": row.get::<String, _>("kind"),
        "category": row.get::<String, _>("category"),
        "source": row.get::<Option<String>, _>("source"),
        "status": row.get::<String, _>("status"),
        "decline_reason": row.get::<Option<String>, _>("decline_reason"),
        "listed_ticker": row.get::<Option<String>, _>("listed_ticker"),
        "created_at": row.get::<DateTime<Utc>, _>("created_at"),
    })
}

async fn create_market_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<MarketRequestInput>,
) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let question = input.question.trim();
    let length = question.chars().count();
    if !(10..=300).contains(&length) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "question must be 10-300 characters",
        );
    }
    let kind = input.kind.trim().to_uppercase();
    if kind != "BINARY" && kind != "FUTURE" {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "kind must be BINARY or FUTURE",
        );
    }
    let category = input.category.trim();
    if !MARKET_REQUEST_CATEGORIES.contains(&category) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "category is not one of the listed categories",
        );
    }
    let source = input
        .source
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if source.map_or(false, |value| value.chars().count() > 200) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "source must be at most 200 characters",
        );
    }
    let today: i64 = match sqlx::query_scalar(
        "SELECT count(*) FROM refdata.market_requests WHERE user_id=$1 AND created_at > now() - interval '1 day'",
    )
    .bind(&principal.user_id)
    .fetch_one(&state.pool)
    .await
    {
        Ok(value) => value,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DATABASE_ERROR",
                &error.to_string(),
            )
        }
    };
    if today >= MARKET_REQUESTS_PER_DAY {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "daily market request limit reached",
        );
    }
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM refdata.market_requests WHERE user_id=$1 AND lower(question)=lower($2) AND status IN ('REQUESTED','UNDER_REVIEW'))",
    )
    .bind(&principal.user_id)
    .bind(question)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(false);
    if duplicate {
        return error_response(
            StatusCode::CONFLICT,
            "ALREADY_REQUESTED",
            "you have already requested this market",
        );
    }
    match sqlx::query(
        "INSERT INTO refdata.market_requests (user_id, question, kind, category, source) VALUES ($1,$2,$3,$4,$5) RETURNING request_id, question, kind, category, source, status, decline_reason, listed_ticker, created_at",
    )
    .bind(&principal.user_id)
    .bind(question)
    .bind(&kind)
    .bind(category)
    .bind(source)
    .fetch_one(&state.pool)
    .await
    {
        Ok(row) => (StatusCode::CREATED, Json(market_request_json(&row))).into_response(),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        ),
    }
}

async fn list_market_requests(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match sqlx::query(
        "SELECT request_id, question, kind, category, source, status, decline_reason, listed_ticker, created_at FROM refdata.market_requests WHERE user_id=$1 ORDER BY created_at DESC, request_id DESC LIMIT 50",
    )
    .bind(&principal.user_id)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => Json(json!({
            "requests": rows.iter().map(market_request_json).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        ),
    }
}

async fn load_api_keys(auth: &Authenticator, pool: &PgPool) -> anyhow::Result<()> {
    let rows = sqlx::query("SELECT k.key_id::text AS key_id, k.limits::text AS limits, k.key_hash, u.user_id, k.scopes, k.expires_at FROM auth.api_keys k JOIN auth.users u ON u.subject_id=k.subject_id WHERE k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())")
        .fetch_all(pool).await?;
    for row in rows {
        let expires_at = row
            .try_get::<Option<DateTime<Utc>>, _>("expires_at")?
            .map(|value| value.timestamp());
        auth.register_api_key_with_limits(
            row.try_get("key_hash")?,
            row.try_get("user_id")?,
            row.try_get("scopes")?,
            expires_at,
            row.try_get::<Option<String>, _>("key_id")?,
            row.try_get::<Option<String>, _>("limits")?.unwrap_or_default(),
        );
    }
    Ok(())
}

async fn list_api_keys(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let user_id = principal.user_id.clone();
    match sqlx::query("SELECT k.key_id, k.key_prefix, k.name, k.scopes, k.created_at, k.expires_at, k.last_used_at, k.revoked_at FROM auth.api_keys k JOIN auth.users u ON u.subject_id=k.subject_id WHERE u.user_id=$1 ORDER BY k.created_at DESC")
        .bind(&user_id).fetch_all(&state.pool).await {
        Ok(rows) => Json(json!({"api_keys": rows.iter().map(|row| json!({"key_id":row.get::<Uuid,_>("key_id"),"key_prefix":row.get::<String,_>("key_prefix"),"name":row.get::<String,_>("name"),"scopes":row.get::<Vec<String>,_>("scopes"),"created_at":row.get::<DateTime<Utc>,_>("created_at"),"expires_at":row.get::<Option<DateTime<Utc>>,_>("expires_at"),"last_used_at":row.get::<Option<DateTime<Utc>>,_>("last_used_at"),"revoked_at":row.get::<Option<DateTime<Utc>>,_>("revoked_at")})).collect::<Vec<_>>() })).into_response(),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
    }
}

async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ApiKeyCreateRequest>,
) -> Response {
    let principal = match authenticated_principal(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let user_id = principal.user_id.clone();
    let name = input.name.trim();
    if name.is_empty() || name.len() > 80 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "name must be 1-80 characters",
        );
    }
    let scopes = match validate_api_key_scopes(input.scopes.unwrap_or_else(default_api_key_scopes))
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    if principal.method == AuthMethod::ApiKey
        && scopes.iter().any(|scope| {
            !principal
                .scopes
                .iter()
                .any(|owned| owned == "*" || owned == scope)
        })
    {
        return error_response(
            StatusCode::FORBIDDEN,
            "PERMISSION_DENIED",
            "an api key cannot grant scopes it does not own",
        );
    }
    let expires_at = match input.expires_at.as_deref() {
        Some(value) => match DateTime::parse_from_rfc3339(value) {
            Ok(value) => Some(value.with_timezone(&Utc)),
            Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "invalid expires_at",
                )
            }
        },
        None => None,
    };
    // Trading caps for the new key. A restricted key may only mint keys at least as restricted.
    let limits = match expansion::parse_limits_input(input.limits.as_ref()) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if principal.method == AuthMethod::ApiKey {
        let parent = match key_context(&principal) {
            Ok(value) => value,
            Err(response) => return response,
        };
        if !limits.is_within(&parent.limits) {
            return error_response(
                StatusCode::FORBIDDEN,
                "PERMISSION_DENIED",
                "an api key cannot create a key with wider limits than its own",
            );
        }
    }
    let limits_json = if limits.is_unrestricted() { None } else { Some(limits.to_json()) };
    let (raw, prefix, hash) = generate_api_key();
    let row =
        match sqlx::query("SELECT subject_id FROM auth.users WHERE user_id=$1 AND status='ACTIVE'")
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await
        {
            Ok(Some(value)) => value,
            Ok(None) => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "UNAUTHENTICATED",
                    "user account not found",
                )
            }
            Err(error) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DATABASE_ERROR",
                    &error.to_string(),
                )
            }
        };
    let subject_id: Uuid = row.get("subject_id");
    let inserted = sqlx::query("INSERT INTO auth.api_keys (subject_id,key_prefix,key_hash,name,scopes,expires_at,limits) VALUES ($1,$2,$3,$4,$5,$6,$7::jsonb) RETURNING key_id,created_at,expires_at")
        .bind(subject_id).bind(&prefix).bind(&hash).bind(name).bind(&scopes).bind(expires_at).bind(&limits_json).fetch_one(&state.pool).await;
    match inserted {
        Ok(row) => {
            state.auth.register_api_key_with_limits(
                hash,
                user_id.clone(),
                scopes.clone(),
                expires_at.map(|value| value.timestamp()),
                Some(row.get::<Uuid, _>("key_id").to_string()),
                limits_json.clone().unwrap_or_default(),
            );
            admin_sync::audit(
                &state.pool,
                admin_sync::AuditEvent {
                    subject_id: Some(subject_id),
                    user_id: user_id.clone(),
                    event_type: "API_KEY_CREATED",
                    key_id: Some(row.get::<Uuid, _>("key_id")),
                    ip: admin_sync::trusted_ip(&headers),
                    user_agent: admin_sync::user_agent(&headers),
                    metadata: json!({"name": name, "key_prefix": prefix}),
                },
            );
            notifications::notify(
                &state.pool,
                &user_id,
                "API_KEY_CREATED",
                "API key created",
                &format!("A new API key \"{name}\" ({prefix}…) was created for your account."),
                json!({"key_id": row.get::<Uuid, _>("key_id"), "name": name, "key_prefix": prefix, "scopes": scopes, "limits": limits}),
            )
            .await;
            Json(json!({"limits":limits,"key_id":row.get::<Uuid,_>("key_id"),"name":name,"key":raw,"key_prefix":prefix,"scopes":scopes,"created_at":row.get::<DateTime<Utc>,_>("created_at"),"expires_at":row.get::<Option<DateTime<Utc>>,_>("expires_at")})).into_response()
        }
        Err(error) if is_unique_violation(&error) => error_response(
            StatusCode::CONFLICT,
            "ALREADY_EXISTS",
            "api key collision; retry",
        ),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DATABASE_ERROR",
            &error.to_string(),
        ),
    }
}

async fn revoke_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(key_id): Path<Uuid>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let row = match sqlx::query("UPDATE auth.api_keys k SET revoked_at=now() FROM auth.users u WHERE k.key_id=$1 AND k.subject_id=u.subject_id AND u.user_id=$2 AND k.revoked_at IS NULL RETURNING k.key_hash")
        .bind(key_id).bind(&user_id).fetch_optional(&state.pool).await {
        Ok(Some(value)) => value,
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "api key not found"),
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR", &error.to_string()),
    };
    state.auth.revoke_api_key(&row.get::<String, _>("key_hash"));
    admin_sync::audit(
        &state.pool,
        admin_sync::AuditEvent {
            subject_id: None,
            user_id: user_id.clone(),
            event_type: "API_KEY_REVOKED",
            key_id: Some(key_id),
            ip: admin_sync::trusted_ip(&headers),
            user_agent: admin_sync::user_agent(&headers),
            metadata: json!({}),
        },
    );
    notifications::notify(
        &state.pool,
        &user_id,
        "API_KEY_REVOKED",
        "API key revoked",
        "An API key on your account was revoked.",
        json!({"key_id": key_id}),
    )
    .await;
    Json(json!({"key_id":key_id,"revoked":true})).into_response()
}

fn default_jwt_scopes() -> Vec<String> {
    vec![
        "markets:read".into(),
        "account:read".into(),
        "orders:read".into(),
        "fills:read".into(),
        "trading:write".into(),
        "websocket:read".into(),
    ]
}
fn default_api_key_scopes() -> Vec<String> {
    vec![
        "markets:read".into(),
        "account:read".into(),
        "orders:read".into(),
        "fills:read".into(),
    ]
}
fn validate_api_key_scopes(scopes: Vec<String>) -> Result<Vec<String>, Response> {
    let allowed = [
        "markets:read",
        "account:read",
        "orders:read",
        "fills:read",
        "trading:write",
        "websocket:read",
    ];
    if scopes.is_empty()
        || scopes
            .iter()
            .any(|scope| !allowed.contains(&scope.as_str()))
    {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "unsupported api key scope",
        ));
    }
    Ok(scopes)
}
fn valid_user_id(value: &str) -> bool {
    (3..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}
fn valid_email(value: &str) -> bool {
    value.len() <= 254
        && value.contains('@')
        && value.split('@').count() == 2
        && value
            .rsplit('@')
            .next()
            .is_some_and(|domain| domain.contains('.'))
}
fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(database) if database.code().as_deref() == Some("23505"))
}

async fn list_markets(State(state): State<AppState>, Query(query): Query<MarketQuery>) -> Response {
    let expected_resolution_from = match query_timestamp(
        query.expected_resolution_from.as_deref(),
        "expected_resolution_from",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expected_resolution_to = match query_timestamp(
        query.expected_resolution_to.as_deref(),
        "expected_resolution_to",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let kind = match query.kind.as_deref() {
        None => 0,
        Some(value) => match kind_value(value) {
            Some(value) => value,
            None => {
                return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid kind")
            }
        },
    };
    // An unrecognised state used to be ignored silently (returning every state); it is an error now.
    let state_filter = match query.state.as_deref() {
        None => 0,
        Some(value) => match state_value(value) {
            Some(value) => value,
            None => {
                return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid state (use a name such as OPEN, or its number)")
            }
        },
    };
    let mut client = state.refdata;
    match rpc(client.list_contracts(ListContractsRequest {
        state: state_filter,
        series_ticker: query.series_ticker.unwrap_or_default(),
        kind,
        event_ticker: query.event_ticker.unwrap_or_default(),
        underlying: query.underlying.unwrap_or_default(),
        category: query.category.unwrap_or_default(),
        expected_resolution_from,
        expected_resolution_to,
        limit: query.limit.unwrap_or(50).clamp(1,500),
        cursor: query.cursor.unwrap_or_default(),
    })).await {
        Ok(response) => Json(json!({"contracts":response.contracts.iter().map(contract_json).collect::<Vec<_>>(),"next_cursor":response.next_cursor})).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn list_series(
    State(state): State<AppState>,
    Query(query): Query<DiscoveryQuery>,
) -> Response {
    let mut client = state.refdata;
    match rpc(client.list_series(ListSeriesRequest {
        limit: query.limit.unwrap_or(100).clamp(1, 200),
        cursor: query.cursor.unwrap_or_default(),
    }))
    .await
    {
        Ok(response) => Json(json!({
            "series": response.series.iter().map(series_json).collect::<Vec<_>>(),
            "next_cursor": response.next_cursor,
        }))
        .into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn list_events(
    State(state): State<AppState>,
    Query(query): Query<DiscoveryQuery>,
) -> Response {
    let expected_resolution_from = match query_timestamp(
        query.expected_resolution_from.as_deref(),
        "expected_resolution_from",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expected_resolution_to = match query_timestamp(
        query.expected_resolution_to.as_deref(),
        "expected_resolution_to",
    ) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.refdata;
    match rpc(client.list_events(ListEventsRequest {
        series_ticker: query.series_ticker.unwrap_or_default(),
        expected_resolution_from,
        expected_resolution_to,
        limit: query.limit.unwrap_or(100).clamp(1, 200),
        cursor: query.cursor.unwrap_or_default(),
    }))
    .await
    {
        Ok(response) => Json(json!({
            "events": response.events.iter().map(event_json).collect::<Vec<_>>(),
            "next_cursor": response.next_cursor,
        }))
        .into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_event(State(state): State<AppState>, Path(event_ticker): Path<String>) -> Response {
    let mut client = state.refdata;
    match rpc(client.get_event(sarvex_contracts::sarvex::v1::GetEventRequest { event_ticker }))
        .await
    {
        Ok(event) => Json(event_json(&event)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_resolution(
    State(state): State<AppState>,
    Path(event_ticker): Path<String>,
) -> Response {
    let mut client = state.oracle;
    match rpc(client.get_resolution(GetResolutionRequest { event_ticker: event_ticker.clone() })).await {
        Ok(resolution) => Json(resolution_json(&resolution)).into_response(),
        Err(error) if resolution_missing(&error) => {
            // Nothing proposed yet. That is the normal state of an open event: answer PENDING if the
            // event exists, 404 if it does not.
            let mut refdata = state.refdata;
            match rpc(refdata.get_event(sarvex_contracts::sarvex::v1::GetEventRequest { event_ticker: event_ticker.clone() })).await {
                Ok(_) => Json(pending_resolution_json(&event_ticker)).into_response(),
                Err(error) if error.code() == Code::NotFound => {
                    error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "event not found")
                }
                Err(error) => grpc_error(error),
            }
        }
        Err(error) => grpc_error(error),
    }
}

/// The oracle has no resolution row for the event. Older oracle builds reported this as an
/// internal error with the same message; both are accepted so the deploy order does not matter.
fn resolution_missing(error: &tonic::Status) -> bool {
    error.code() == Code::NotFound
        || (error.code() == Code::Internal && error.message().contains("resolution not found"))
}

/// Resolution of an event nothing has been proposed for yet. Same keys as a real resolution.
fn pending_resolution_json(event_ticker: &str) -> Value {
    json!({
        "event_ticker": event_ticker,
        "status": "PENDING",
        "outcome": null,
        "numeric_value": null,
        "categorical_value": null,
        "attestations": [],
        "proposed_at": null,
        "finalized_at": null,
    })
}

async fn get_settlement(State(state): State<AppState>, Path(ticker): Path<String>) -> Response {
    let mut client = state.settlement;
    match rpc(client.get_settlement(GetSettlementRequest { ticker })).await {
        Ok(settlement) => Json(settlement_json(&settlement)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_market(State(state): State<AppState>, Path(ticker): Path<String>) -> Response {
    let mut client = state.refdata;
    match rpc(client.get_contract(GetContractRequest { ticker })).await {
        Ok(contract) => Json(contract_json(&contract)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_orderbook(
    State(state): State<AppState>,
    Path(ticker): Path<String>,
    Query(query): Query<OrderBookQuery>,
) -> Response {
    let depth = query.depth.unwrap_or(20).clamp(1, 100);
    // The YES/NO view needs the contract kind; without it the plain YES book
    // is still returned.
    let mut refdata = state.refdata.clone();
    let binary = rpc(refdata.get_contract(GetContractRequest {
        ticker: ticker.clone(),
    }))
    .await
    .map(|contract| contract.kind == ContractKind::Binary as i32)
    .unwrap_or(false);
    match state.me.get_book_snapshot(ticker, depth).await {
        Ok(snapshot) => {
            let mut body = book_snapshot_json(&snapshot);
            if binary {
                add_outcome_books(&mut body, &snapshot);
            }
            Json(body).into_response()
        }
        Err(error) => me_core_error(error),
    }
}

async fn list_market_fills(
    State(state): State<AppState>,
    Path(ticker): Path<String>,
    Query(query): Query<FillQuery>,
) -> Response {
    // from_time / to_time (RFC 3339) bound the fills by time, so a chart can ask for just its window.
    let from_time = match query_timestamp(query.from_time.as_deref(), "from_time") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let to_time = match query_timestamp(query.to_time.as_deref(), "to_time") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.orders;
    match rpc(client.list_fills(ListFillsRequest { ticker, from_global_seq: query.from_global_seq.unwrap_or(0), to_global_seq: query.to_global_seq.unwrap_or(0), limit: query.limit.unwrap_or(100).clamp(1,500), cursor: query.cursor.unwrap_or_default(), user_id: String::new(), order_id: String::new(), from_time, to_time })).await {
        Ok(response) => Json(json!({"fills":response.fills.iter().map(public_fill_json).collect::<Vec<_>>(),"next_cursor":response.next_cursor})).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn list_account_fills(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<FillQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let from_time = match query_timestamp(query.from_time.as_deref(), "from_time") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let to_time = match query_timestamp(query.to_time.as_deref(), "to_time") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.orders;
    let request = ListFillsRequest {
        ticker: query.ticker.unwrap_or_default(),
        from_global_seq: query.from_global_seq.unwrap_or(0),
        to_global_seq: query.to_global_seq.unwrap_or(0),
        limit: query.limit.unwrap_or(100).clamp(1, 500),
        cursor: query.cursor.unwrap_or_default(),
        user_id: user_id.clone(),
        order_id: query.order_id.unwrap_or_default(),
        from_time,
        to_time,
    };
    match rpc(client.list_fills(request)).await {
        Ok(response) => Json(json!({
            "fills": response
                .fills
                .iter()
                .filter_map(|fill| private_fill_record_json(fill, &user_id))
                .collect::<Vec<_>>(),
            "next_cursor": response.next_cursor,
        }))
        .into_response(),
        Err(error) => grpc_error(error),
    }
}

/// Validates one order and sends it to the router. Shared by `POST /v1/orders`,
/// `POST /v1/orders/batch`, amend-by-replace and close-position.
pub(crate) async fn execute_order(
    state: &AppState,
    user_id: &str,
    key: &KeyContext,
    input: OrderInput,
    idempotency_key: &str,
) -> Result<(Value, StatusCode), Response> {
    // Nothing new is accepted unless the exchange is OPEN (the router enforces this too).
    expansion::exchange_gate(&state.pool, sarvex_domain::exchange::ExchangeOp::NewOrder).await?;
    {
        let requested = input.order_type.as_deref().or(input.type_alias.as_deref()).unwrap_or("LIMIT");
        if triggers::is_trigger_type(requested) {
            let order_type = requested.to_owned();
            return triggers::place_trigger(state, user_id, key, input, &order_type).await;
        }
    }
    if input.client_order_id.len() > 128 {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "client_order_id must be 128 characters or fewer",
        ));
    }
    if input.side.trim() != input.side || input.side != input.side.to_ascii_uppercase() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "side must use an uppercase enum value",
        ));
    }
    if input.action.trim() != input.action || input.action != input.action.to_ascii_uppercase() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "action must use an uppercase enum value",
        ));
    }
    let side = match side_value(&input.side) {
        Some(value) => value,
        None => return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid side")),
    };
    let action = match action_value(&input.action) {
        Some(value) => value,
        None => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "invalid action",
            ))
        }
    };
    let order_type = input
        .order_type
        .as_deref()
        .or(input.type_alias.as_deref())
        .unwrap_or("LIMIT");
    if !matches!(order_type, "LIMIT" | "MARKET") {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "invalid order_type",
        ));
    }
    let market = order_type == "MARKET";
    if !input.tif.is_empty() && !matches!(input.tif.as_str(), "GTC" | "IOC" | "FOK") {
        return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid tif"));
    }
    if !input.stp.is_empty()
        && !matches!(
            input.stp.as_str(),
            "UNSPECIFIED" | "TAKER_AT_CROSS" | "MAKER"
        )
    {
        return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid stp"));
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
        Err(error) if error.code() == Code::NotFound => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "unknown ticker",
            ))
        }
        Err(error) => return Err(grpc_error(error)),
    };
    let side_is_binary = side == Side::Yes as i32 || side == Side::No as i32;
    let side_is_futures = side == Side::Long as i32 || side == Side::Short as i32;
    let valid_side = match ContractKind::try_from(contract.kind).ok() {
        Some(ContractKind::Binary) => side_is_binary,
        Some(ContractKind::Scalar) => side_is_futures,
        _ => false,
    };
    if !valid_side {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "side does not match the contract kind",
        ));
    }
    let price_ticks = if market {
        let snapshot = match state.me.get_book_snapshot(input.ticker.clone(), 1).await {
            Ok(snapshot) => snapshot,
            Err(error) => return Err(me_core_error(error)),
        };
        match market_protection_price(side, action, &contract, &snapshot) {
            Ok(price) => price,
            Err(reason) => {
                return Err(error_response(StatusCode::BAD_REQUEST, "MARKET_NOT_AVAILABLE", &reason))
            }
        }
    } else {
        input.price_ticks
    };
    // CM-05: me-core books every order on one YES/LONG book, and risk sizes holds from the
    // normalised order. NO becomes YES at the complement price and SHORT becomes LONG at the
    // same price, with the action flipped. Market orders already carry a YES-book price.
    let (side, action, price_ticks) = normalize_order_side(
        side,
        action,
        price_ticks,
        market,
        contract.min_price_ticks,
        contract.max_price_ticks,
    );
    let expires_at = match input.expires_at.as_deref() {
        Some(value) => match parse_timestamp(value) {
            Ok(value) => value,
            Err(_) => {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "invalid expires_at",
                ))
            }
        },
        None => None,
    };
    if expires_at
        .as_ref()
        .and_then(|value| DateTime::<Utc>::from_timestamp(value.seconds, value.nanos as u32))
        .is_some_and(|value| value <= Utc::now())
    {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expires_at must be in the future",
        ));
    }
    // Per-key caps, first line of defence (the router re-checks as the authority).
    if !key.limits.is_unrestricted() {
        let is_binary = ContractKind::try_from(contract.kind).ok() == Some(ContractKind::Binary);
        let risk_ticks = if is_binary && action != Action::Buy as i32 {
            contract.max_price_ticks - price_ticks + contract.min_price_ticks
        } else {
            price_ticks
        };
        let notional = sarvex_domain::fees::trade_notional_micro(is_binary, risk_ticks, input.count, contract.tick_value_micro);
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
    let mut client = state.orders.clone();
    let (value, response_status) = match rpc(client.submit_order(SubmitOrderRequest {
        user_id: user_id.to_owned(),
        client_order_id: input.client_order_id,
        ticker: input.ticker,
        side,
        action,
        price_ticks,
        count: input.count,
        tif: if market {
            TimeInForce::Ioc as i32
        } else {
            tif_value(&input.tif)
        },
        post_only: input.post_only && !market,
        reduce_only: input.reduce_only.unwrap_or(false),
        stp: stp_value(&input.stp),
        expires_at,
        idempotency_key: idempotency_key.to_owned(),
        api_key_id: key.key_id.clone(),
        key_limits_json: key.limits_json.clone(),
    }))
    .await
    {
        Ok(response) => {
            let status = order_rejection_status(&response.reject_code);
            (
                json!({"order":response.order.as_ref().map(order_json),"fills":response.fills.iter().map(fill_json).collect::<Vec<_>>(),"reject_code":response.reject_code,"reject_reason":response.reject_reason}),
                status,
            )
        }
        Err(error) => return Err(grpc_error(error)),
    };
    Ok((value, response_status))
}

async fn submit_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<OrderInput>, JsonRejection>,
) -> Response {
    let input = match body {
        Ok(Json(input)) => input,
        Err(error) => {
            let status = match error {
                JsonRejection::JsonSyntaxError(_) => StatusCode::BAD_REQUEST,
                JsonRejection::JsonDataError(_) => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_REQUEST,
            };
            return error_response(status, "INVALID_ARGUMENT", "invalid JSON request body");
        }
    };
    let (user_id, key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let request_body = json!(&input);
    if let Some(response) = match replay_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/orders",
        &idempotency_key,
        &request_body,
    )
    .await
    {
        Ok(value) => value,
        Err(response) => return response,
    } {
        return response;
    }
    let outcome = async {
    let (value, response_status) = match execute_order(&state, &user_id, &key, input, &idempotency_key).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/orders",
        &idempotency_key,
        &request_body,
        &value,
        response_status,
    )
    .await
    {
        return response;
    }
    (response_status, Json(value)).into_response()
    }
    .await;
    finalize_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/orders",
        &idempotency_key,
        &request_body,
        outcome,
    )
    .await
}

async fn list_orders(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OrderQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(db_status) = query.status.as_deref().and_then(triggers::trigger_status_filter) {
        let limit = i64::from(query.limit.unwrap_or(100).clamp(1, 500));
        return match triggers::list_triggers(&state.pool, &user_id, query.ticker.as_deref().unwrap_or(""), db_status, limit).await {
            Ok(orders) => Json(json!({"orders": orders, "next_cursor": ""})).into_response(),
            Err(response) => response,
        };
    }
    let status = match query.status.as_deref() {
        Some(value) => match order_status_value(value) {
            Some(value) => value,
            None => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "invalid order status",
                )
            }
        },
        None => 0,
    };
    let mut client = state.orders;
    match rpc(client.list_orders(ListOrdersRequest { user_id, ticker: query.ticker.unwrap_or_default(), status, limit: query.limit.unwrap_or(100).clamp(1,500), cursor: query.cursor.unwrap_or_default() })).await {
        Ok(response) => Json(json!({"orders":response.orders.iter().map(order_json).collect::<Vec<_>>(),"next_cursor":response.next_cursor})).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if triggers::is_trigger_id(&order_id) {
        return match triggers::get_trigger(&state.pool, &user_id, &order_id).await {
            Ok(Some(order)) => Json(order).into_response(),
            Ok(None) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "order not found"),
            Err(response) => response,
        };
    }
    let mut client = state.orders;
    match rpc(client.get_order(GetOrderRequest {
        user_id,
        key: Some(get_order_request::Key::OrderId(order_id)),
    }))
    .await
    {
        Ok(order) => Json(order_json(&order)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn cancel_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(order_id): Path<String>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) = expansion::exchange_gate(&state.pool, sarvex_domain::exchange::ExchangeOp::Cancel).await {
        return response;
    }
    let request_path = format!("/v1/orders/{order_id}/cancel");
    let request_body = json!({"order_id": order_id});
    if let Some(response) = match replay_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &request_path,
        &idempotency_key,
        &request_body,
    )
    .await
    {
        Ok(value) => value,
        Err(response) => return response,
    } {
        return response;
    }
    let outcome = async {
    let value = if triggers::is_trigger_id(&order_id) {
        match triggers::cancel_trigger(&state.pool, &user_id, &order_id).await {
            Ok(Ok(order)) => json!({"order": order, "reject_code": "", "reject_reason": ""}),
            Ok(Err((code, reason, order))) => {
                let value = json!({"order": order, "reject_code": code, "reject_reason": reason});
                return (StatusCode::BAD_REQUEST, Json(value)).into_response();
            }
            Err(response) => return response,
        }
    } else {
    let mut client = state.orders.clone();
    match rpc(client.cancel_order(CancelOrderRequest {
        user_id: user_id.clone(),
        order_id,
        client_order_id: String::new(),
    }))
    .await
    {
        Ok(response) => {
            json!({"order":response.order.as_ref().map(order_json),"reject_code":response.reject_code,"reject_reason":response.reject_reason})
        }
        Err(error) => return grpc_error(error),
    }
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &request_path,
        &idempotency_key,
        &request_body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
    }
    .await;
    finalize_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &request_path,
        &idempotency_key,
        &request_body,
        outcome,
    )
    .await
}

async fn get_balance(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.ledger;
    match rpc(client.get_balance(GetBalanceRequest { user_id })).await {
        Ok(balance) => Json(balance_json(&balance)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_account_risk(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match account_risk_value(&state, &user_id).await {
        Ok(value) => Json(value).into_response(),
        Err(response) => response,
    }
}

/// Everything `GET /v1/account/risk` reports. Also the account block of the portfolio.
pub(crate) async fn account_risk_value(state: &AppState, user_id: &str) -> Result<Value, Response> {
    let user_id = user_id.to_owned();
    let mut ledger = state.ledger.clone();
    let balance = match rpc(ledger.get_balance(GetBalanceRequest {
        user_id: user_id.clone(),
    }))
    .await
    {
        Ok(value) => value,
        Err(error) => return Err(grpc_error(error)),
    };

    let mut positions = state.positions.clone();
    let positions_response = match rpc(positions.list_positions(ListPositionsRequest {
        user_id: user_id.clone(),
        include_closed: false,
        limit: 500,
        cursor: String::new(),
    }))
    .await
    {
        Ok(value) => value,
        Err(error) => return Err(grpc_error(error)),
    };

    let mut orders = state.orders.clone();
    let orders_response = match rpc(orders.list_orders(ListOrdersRequest {
        user_id: user_id.clone(),
        ticker: String::new(),
        status: 0,
        limit: 500,
        cursor: String::new(),
    }))
    .await
    {
        Ok(value) => value,
        Err(error) => return Err(grpc_error(error)),
    };

    let mut risk = state.risk.clone();
    let limits = match rpc(risk.get_user_limits(GetUserLimitsRequest {
        user_id: user_id.clone(),
    }))
    .await
    {
        Ok(value) => value,
        Err(error) => return Err(grpc_error(error)),
    };

    let realized_pnl = match checked_position_sum(
        positions_response
            .positions
            .iter()
            .map(|position| position.realized_pnl_micro_usdc),
    ) {
        Ok(value) => value,
        Err(response) => return Err(response),
    };
    let unrealized_pnl = match checked_position_sum(
        positions_response
            .positions
            .iter()
            .map(|position| position.unrealized_pnl_micro_usdc),
    ) {
        Ok(value) => value,
        Err(response) => return Err(response),
    };
    let position_cost = match checked_position_cost(&positions_response.positions) {
        Ok(value) => value,
        Err(response) => return Err(response),
    };
    let equity = match balance.total_micro_usdc.checked_add(unrealized_pnl) {
        Some(value) => value,
        None => {
            return Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "NUMERIC_OVERFLOW",
                "account equity exceeds supported range",
            ))
        }
    };
    let open_orders = orders_response
        .orders
        .iter()
        .filter(|order| {
            matches!(
                OrderStatus::try_from(order.status).ok(),
                Some(OrderStatus::Open | OrderStatus::Partial)
            )
        })
        .count();
    let as_of_global_seq = positions_response
        .positions
        .iter()
        .map(|position| position.last_global_seq)
        .max()
        .unwrap_or_default();

    Ok(json!({
        "user_id": user_id,
        "cash_micro_usdc": balance.cash_micro_usdc,
        "held_micro_usdc": balance.held_micro_usdc,
        "total_micro_usdc": balance.total_micro_usdc,
        "available_collateral_micro_usdc": balance.cash_micro_usdc,
        "equity_micro_usdc": equity,
        "position_cost_micro_usdc": position_cost,
        "realized_pnl_micro_usdc": realized_pnl,
        "unrealized_pnl_micro_usdc": unrealized_pnl,
        "open_positions": positions_response.positions.len(),
        "open_orders": open_orders,
        "as_of_global_seq": as_of_global_seq,
        "limits": user_limits_json(&limits),
        "calculation_basis": {
            "available_collateral": "ledger cash balance; held collateral is reported separately",
            "equity": "ledger total balance plus position unrealized P&L",
            "position_cost": "sum of absolute net quantity multiplied by absolute average cost"
        }
    }))
}

/// The JSON body of `GET /v1/account/margin`.
pub(crate) fn account_margin_json(margin: &sarvex_contracts::sarvex::v1::AccountMargin) -> Value {
    json!({
            "user_id": margin.user_id,
            "mode": margin.mode,
            "total_margin_micro_usdc": margin.total_margin_micro_usdc,
            "total_standalone_micro_usdc": margin.total_standalone_micro_usdc,
            "savings_micro_usdc": margin.savings_micro_usdc,
            "events": margin.events.iter().map(|event| json!({
                "event_ticker": event.event_ticker,
                "margin_model": event.margin_model,
                "eligible": event.eligible,
                "ineligible_reason": event.ineligible_reason,
                "margin_micro_usdc": event.margin_micro_usdc,
                "position_requirement_micro_usdc": event.position_requirement_micro_usdc,
                "order_margin_micro_usdc": event.order_margin_micro_usdc,
                "standalone_micro_usdc": event.standalone_micro_usdc,
                "worst_outcome": event.worst_outcome,
                "tickers": event.tickers,
            })).collect::<Vec<_>>(),
    })
}

/// Cross margin per event (Stage 1). Served in SHADOW mode: computed from live
/// positions and working orders, no money moves.
async fn get_account_margin(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.risk;
    match rpc(client.get_account_margin(GetAccountMarginRequest { user_id })).await {
        Ok(margin) => Json(account_margin_json(&margin))
        .into_response(),
        Err(error) => grpc_error(error),
    }
}

/// What-if: cross margin on the order's event before and after adding the order.
/// Read-only, so no Idempotency-Key is required.
async fn preview_account_margin(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<MarginPreviewInput>, JsonRejection>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Ok(Json(input)) = body else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "invalid JSON request body",
        );
    };
    let (Some(side), Some(action)) = (side_value(&input.side), action_value(&input.action)) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "invalid side or action",
        );
    };
    let mut client = state.risk;
    match rpc(client.preview_margin(PreviewMarginRequest {
        user_id,
        ticker: input.ticker,
        side,
        action,
        price_ticks: input.price_ticks,
        count: input.count,
    }))
    .await
    {
        Ok(preview) => Json(json!({
            "event_ticker": preview.event_ticker,
            "eligible": preview.eligible,
            "ineligible_reason": preview.ineligible_reason,
            "margin_before_micro_usdc": preview.margin_before_micro_usdc,
            "margin_after_micro_usdc": preview.margin_after_micro_usdc,
            "delta_micro_usdc": preview.delta_micro_usdc,
            "standalone_delta_micro_usdc": preview.standalone_delta_micro_usdc,
        }))
        .into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.ledger;
    match rpc(client.get_account_history(GetAccountHistoryRequest {
        user_id,
        limit: query.limit.unwrap_or(100).clamp(1, 500),
        cursor: query.cursor.unwrap_or_default(),
    }))
    .await
    {
        Ok(response) => {
            Json(json!({"entries":response.entries.iter().map(history_entry_json).collect::<Vec<_>>(),"next_cursor":response.next_cursor}))
                .into_response()
        }
        Err(error) => grpc_error(error),
    }
}

async fn list_positions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PositionQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.positions;
    match rpc(client.list_positions(ListPositionsRequest {
        user_id,
        include_closed: query.include_closed.unwrap_or(false),
        limit: query.limit.unwrap_or(100).clamp(1, 500),
        cursor: query.cursor.unwrap_or_default(),
    })).await {
        Ok(response) => Json(json!({"positions":response.positions.iter().map(position_json).collect::<Vec<_>>(),"next_cursor":response.next_cursor})).into_response(), Err(error) => grpc_error(error),
    }
}

async fn get_position(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(ticker): Path<String>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.positions;
    match rpc(client.get_position(GetPositionRequest { user_id, ticker })).await {
        Ok(position) => Json(position_json(&position)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_open_interest(State(state): State<AppState>, Path(ticker): Path<String>) -> Response {
    let mut client = state.positions;
    match rpc(client.get_open_interest(GetOpenInterestRequest { ticker })).await {
        Ok(value) => Json(json!({"ticker":value.ticker,"total_open_long":value.total_open_long,"total_open_short":value.total_open_short,"as_of_global_seq":value.as_of_global_seq,"as_of":timestamp_json(value.as_of.as_ref())})).into_response(), Err(error) => grpc_error(error),
    }
}

async fn create_rfq(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<RfqInput>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let side = match side_value(&input.side) {
        Some(value) => value,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "invalid RFQ side",
            )
        }
    };
    let action = match action_value(&input.action) {
        Some(value) => value,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "invalid RFQ action",
            )
        }
    };
    let expires_at = match parse_timestamp(&input.expires_at) {
        Ok(Some(value)) => value,
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "invalid RFQ expires_at",
            )
        }
    };
    let key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let body = json!(&input);
    if let Some(response) =
        match replay_idempotency(&state.pool, &user_id, "POST", "/v1/rfqs", &key, &body).await {
            Ok(value) => value,
            Err(response) => return response,
        }
    {
        return response;
    }
    let mut client = state.rfq.clone();
    let value = match rpc(client.create_rfq(CreateRfqRequest {
        creator_user_id: user_id.clone(),
        client_rfq_id: input.client_rfq_id,
        ticker: input.ticker,
        side,
        action,
        requested_count: input.requested_count,
        expires_at: Some(expires_at),
        idempotency_key: key.clone(),
    }))
    .await
    {
        Ok(rfq) => json!({"rfq": rfq_json(&rfq)}),
        Err(error) => return grpc_error(error),
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/rfqs",
        &key,
        &body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
}

#[derive(Debug, Default, Deserialize)]
struct RfqListQuery {
    /// CREATOR (default), MAKER or ANY.
    role: Option<String>,
    /// OPEN, ACCEPTED_PENDING_EXECUTION, EXECUTED, CANCELLED, EXPIRED or REJECTED.
    status: Option<String>,
    ticker: Option<String>,
    limit: Option<i32>,
    cursor: Option<String>,
}

fn rfq_status_filter(value: &str) -> Option<i32> {
    use sarvex_contracts::sarvex::v1::RfqStatus;
    Some(match value.trim().to_ascii_uppercase().as_str() {
        "OPEN" => RfqStatus::Open as i32,
        "ACCEPTED_PENDING_EXECUTION" => RfqStatus::AcceptedPendingExecution as i32,
        "EXECUTED" => RfqStatus::Executed as i32,
        "CANCELLED" => RfqStatus::Cancelled as i32,
        "EXPIRED" => RfqStatus::Expired as i32,
        "REJECTED" => RfqStatus::Rejected as i32,
        _ => return None,
    })
}

/// The caller's own RFQs: those they created and, with `role=maker` or `any`, those they have quoted.
/// RFQs stay private to their creator and the makers who quoted them; there is no public feed.
async fn list_rfqs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<RfqListQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let status = match query.status.as_deref() {
        None | Some("") => 0,
        Some(value) => match rfq_status_filter(value) {
            Some(status) => status,
            None => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "invalid rfq status"),
        },
    };
    let mut client = state.rfq.clone();
    match rpc(client.list_rfqs(ListRfqsRequest {
        user_id,
        role: query.role.unwrap_or_default(),
        status,
        ticker: query.ticker.unwrap_or_default(),
        limit: query.limit.unwrap_or(50),
        cursor: query.cursor.unwrap_or_default(),
    }))
    .await
    {
        Ok(response) => Json(json!({"rfqs": response.rfqs.iter().map(rfq_json).collect::<Vec<_>>(), "next_cursor": response.next_cursor})).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn get_rfq(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(rfq_id): Path<String>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.rfq.clone();
    match rpc(client.get_rfq(GetRfqRequest { user_id, rfq_id })).await {
        Ok(rfq) => Json(rfq_json(&rfq)).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn list_rfq_quotes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(rfq_id): Path<String>,
    Query(query): Query<OrderQuery>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut client = state.rfq.clone();
    match rpc(client.list_quotes(ListQuotesRequest { user_id, rfq_id, limit: query.limit.unwrap_or(100).clamp(1, 500), cursor: query.cursor.unwrap_or_default() })).await {
        Ok(response) => Json(json!({"quotes": response.quotes.iter().map(rfq_quote_json).collect::<Vec<_>>(), "next_cursor": response.next_cursor})).into_response(),
        Err(error) => grpc_error(error),
    }
}

async fn submit_rfq_quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(rfq_id): Path<String>,
    Json(input): Json<RfqQuoteInput>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expires_at = match parse_timestamp(&input.expires_at) {
        Ok(Some(value)) => value,
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "invalid quote expires_at",
            )
        }
    };
    let key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let body = json!({"rfq_id":rfq_id,"quote":input});
    let path = format!("/v1/rfqs/{rfq_id}/quotes");
    if let Some(response) =
        match replay_idempotency(&state.pool, &user_id, "POST", &path, &key, &body).await {
            Ok(value) => value,
            Err(response) => return response,
        }
    {
        return response;
    }
    let mut client = state.rfq.clone();
    let value = match rpc(client.submit_quote(SubmitQuoteRequest {
        maker_user_id: user_id.clone(),
        quote_id: input.quote_id,
        rfq_id: rfq_id.clone(),
        bid_price_ticks: input.bid_price_ticks,
        offer_price_ticks: input.offer_price_ticks,
        available_count: input.available_count,
        expires_at: Some(expires_at),
        idempotency_key: key.clone(),
    }))
    .await
    {
        Ok(quote) => json!({"quote":rfq_quote_json(&quote)}),
        Err(error) => return grpc_error(error),
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &path,
        &key,
        &body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
}

async fn cancel_rfq(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(rfq_id): Path<String>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let path = format!("/v1/rfqs/{rfq_id}/cancel");
    let body = json!({"rfq_id":rfq_id});
    if let Some(response) =
        match replay_idempotency(&state.pool, &user_id, "POST", &path, &key, &body).await {
            Ok(value) => value,
            Err(response) => return response,
        }
    {
        return response;
    }
    let mut client = state.rfq.clone();
    let value = match rpc(client.cancel_rfq(CancelRfqRequest {
        creator_user_id: user_id.clone(),
        rfq_id: rfq_id.clone(),
        idempotency_key: key.clone(),
    }))
    .await
    {
        Ok(rfq) => json!({"rfq":rfq_json(&rfq)}),
        Err(error) => return grpc_error(error),
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &path,
        &key,
        &body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
}

async fn cancel_rfq_quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((rfq_id, quote_id)): Path<(String, String)>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let path = format!("/v1/rfqs/{rfq_id}/quotes/{quote_id}/cancel");
    let body = json!({"rfq_id":rfq_id,"quote_id":quote_id});
    if let Some(response) =
        match replay_idempotency(&state.pool, &user_id, "POST", &path, &key, &body).await {
            Ok(value) => value,
            Err(response) => return response,
        }
    {
        return response;
    }
    let mut client = state.rfq.clone();
    let value = match rpc(client.cancel_quote(CancelQuoteRequest {
        maker_user_id: user_id.clone(),
        quote_id: quote_id.clone(),
        idempotency_key: key.clone(),
    }))
    .await
    {
        Ok(quote) => json!({"quote":rfq_quote_json(&quote)}),
        Err(error) => return grpc_error(error),
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &path,
        &key,
        &body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
}

async fn accept_rfq_quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((rfq_id, quote_id)): Path<(String, String)>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "trading:write") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let path = format!("/v1/rfqs/{rfq_id}/quotes/{quote_id}/accept");
    let body = json!({"rfq_id":rfq_id,"quote_id":quote_id});
    if let Some(response) =
        match replay_idempotency(&state.pool, &user_id, "POST", &path, &key, &body).await {
            Ok(value) => value,
            Err(response) => return response,
        }
    {
        return response;
    }
    let mut client = state.rfq.clone();
    let value = match rpc(client.accept_quote(AcceptQuoteRequest {
        creator_user_id: user_id.clone(),
        rfq_id: rfq_id.clone(),
        quote_id: quote_id.clone(),
        idempotency_key: key.clone(),
    }))
    .await
    {
        Ok(rfq) => json!({"rfq":rfq_json(&rfq),"execution_pending":true}),
        Err(error) => return grpc_error(error),
    };
    if let Err(response) = store_idempotency(
        &state.pool,
        &user_id,
        "POST",
        &path,
        &key,
        &body,
        &value,
        StatusCode::OK,
    )
    .await
    {
        return response;
    }
    Json(value).into_response()
}

async fn demo_deposit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<DepositInput>,
) -> Response {
    let user_id = match authenticated_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let request_body = json!(&input);
    if let Some(response) = match replay_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/demo/deposits/credit",
        &idempotency_key,
        &request_body,
    )
    .await
    {
        Ok(value) => value,
        Err(response) => return response,
    } {
        return response;
    }
    let outcome = async {
    let amount = input
        .amount_micro_usdc
        .or_else(|| {
            input
                .amount_usdc
                .map(|value| value.saturating_mul(1_000_000))
        })
        .unwrap_or(0);
    if amount <= 0 || amount > 1_000_000_000_000 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "valid deposit amount is required",
        );
    }
    let mut client = state.ledger;
    match rpc(client.admin_credit_deposit(
        sarvex_contracts::sarvex::v1::AdminCreditDepositRequest {
            user_id: user_id.clone(),
            amount_micro_usdc: amount,
            note: input
                .note
                .unwrap_or_else(|| "frontend demo deposit".to_owned()),
        },
    ))
    .await
    {
        Ok(_) => match rpc(client.get_balance(GetBalanceRequest {
            user_id: user_id.clone(),
        }))
        .await
        {
            Ok(balance) => {
                let value = json!({"ok":true,"balance":balance_json(&balance)});
                if let Err(response) = store_idempotency(
                    &state.pool,
                    &user_id,
                    "POST",
                    "/v1/demo/deposits/credit",
                    &idempotency_key,
                    &request_body,
                    &value,
                    StatusCode::OK,
                )
                .await
                {
                    return response;
                }
                Json(value).into_response()
            }
            Err(error) => grpc_error(error),
        },
        Err(error) => grpc_error(error),
    }
    }
    .await;
    finalize_idempotency(
        &state.pool,
        &user_id,
        "POST",
        "/v1/demo/deposits/credit",
        &idempotency_key,
        &request_body,
        outcome,
    )
    .await
}

async fn rpc<T>(
    future: impl std::future::Future<Output = Result<tonic::Response<T>, tonic::Status>>,
) -> Result<T, tonic::Status> {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .map_err(|_| tonic::Status::deadline_exceeded("gateway upstream timeout"))?
        .map(|response| response.into_inner())
}

fn authenticated_user(headers: &HeaderMap, auth: &Authenticator) -> Result<String, Response> {
    authenticated_principal(headers, auth).map(|principal| principal.user_id)
}

/// The caps of the API key a request was made with (unrestricted for Bearer sessions).
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyContext {
    pub key_id: String,
    pub limits_json: String,
    pub limits: sarvex_domain::guards::KeyLimits,
}

/// Parses the key's caps; a key whose stored caps cannot be read is refused (fail closed).
pub(crate) fn key_context(principal: &sarvex_auth::Principal) -> Result<KeyContext, Response> {
    let limits = sarvex_domain::guards::KeyLimits::from_json(&principal.limits_json).map_err(|_| {
        error_response(StatusCode::FORBIDDEN, "KEY_LIMIT_EXCEEDED", "this API key's limits are unreadable; recreate the key")
    })?;
    Ok(KeyContext {
        key_id: principal.key_id.clone().unwrap_or_default(),
        limits_json: if limits.is_unrestricted() { String::new() } else { limits.to_json() },
        limits,
    })
}

/// Authenticates a caller allowed to trade (`trading:write`) and returns their key caps.
pub(crate) fn authenticated_trader(
    headers: &HeaderMap,
    auth: &Authenticator,
) -> Result<(String, KeyContext), Response> {
    let principal = authenticated_principal(headers, auth)?;
    if !principal.scopes.iter().any(|scope| scope == "*" || scope == "trading:write") {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "PERMISSION_DENIED",
            "credential does not have the required scope",
        ));
    }
    let key = key_context(&principal)?;
    if let Err(violation) = sarvex_domain::guards::check_mutation(&key.limits) {
        return Err(expansion::key_limit_response(&violation));
    }
    Ok((principal.user_id, key))
}

fn authenticated_user_with_scope(
    headers: &HeaderMap,
    auth: &Authenticator,
    required_scope: &str,
) -> Result<String, Response> {
    let principal = authenticated_principal(headers, auth)?;
    if required_scope == "trading:write" {
        // Read-only keys may not mutate anything, whatever their scopes say.
        let key = key_context(&principal)?;
        if let Err(violation) = sarvex_domain::guards::check_mutation(&key.limits) {
            return Err(expansion::key_limit_response(&violation));
        }
    }
    if principal
        .scopes
        .iter()
        .any(|scope| scope == "*" || scope == required_scope)
    {
        Ok(principal.user_id)
    } else {
        Err(error_response(
            StatusCode::FORBIDDEN,
            "PERMISSION_DENIED",
            "credential does not have the required scope",
        ))
    }
}

fn authenticated_principal(
    headers: &HeaderMap,
    auth: &Authenticator,
) -> Result<sarvex_auth::Principal, Response> {
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    let api_key = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    let principal = auth.verify_request(authorization, api_key)
        .map_err(|_error| {
            error_response(
                StatusCode::UNAUTHORIZED,
                "UNAUTHENTICATED",
                "invalid or missing credentials",
            )
        })?;
    // Suspended or closed accounts are refused here, on every route, within seconds of the change.
    if admin_sync::is_blocked(&principal.user_id) {
        return Err(error_response(StatusCode::FORBIDDEN, "ACCOUNT_INACTIVE", "account is not active"));
    }
    // IP allow-list of the key, when it has one. The client address is taken from the proxy
    // headers the edge sets; a key with an allow-list is refused when no address is known.
    if !principal.limits_json.is_empty() {
        if let Ok(limits) = sarvex_domain::guards::KeyLimits::from_json(&principal.limits_json) {
            if let Err(violation) = sarvex_domain::guards::check_ip(&limits, expansion::client_ip(headers).as_deref()) {
                return Err(expansion::key_limit_response(&violation));
            }
        }
    }
    admin_sync::record_request(&principal);
    Ok(principal)
}

fn required_header(headers: &HeaderMap, name: &str) -> Result<String, Response> {
    let value = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .trim();
    if value.is_empty() {
        Err(error_response(
            StatusCode::BAD_REQUEST,
            "IDEMPOTENCY_KEY_REQUIRED",
            "Idempotency-Key header is required",
        ))
    } else {
        Ok(value.to_owned())
    }
}

fn request_hash(value: &Value) -> String {
    let mut digest = Sha256::new();
    digest.update(serde_json::to_vec(value).unwrap_or_default());
    format!("{:x}", digest.finalize())
}

async fn replay_idempotency(
    pool: &PgPool,
    user_id: &str,
    method: &str,
    path: &str,
    key: &str,
    request: &Value,
) -> Result<Option<Response>, Response> {
    let hash = request_hash(request);
    sqlx::query("DELETE FROM gateway.idempotency_records WHERE user_id=$1 AND method=$2 AND request_path=$3 AND idempotency_key=$4 AND expires_at <= now()")
        .bind(user_id)
        .bind(method)
        .bind(path)
        .bind(key)
        .execute(pool)
        .await
        .map_err(|error| error_response(StatusCode::SERVICE_UNAVAILABLE, "IDEMPOTENCY_STORE_UNAVAILABLE", &error.to_string()))?;
    let inserted = sqlx::query("INSERT INTO gateway.idempotency_records (user_id, method, request_path, idempotency_key, request_hash, operation_id, status, response_status, response_body) VALUES ($1,$2,$3,$4,$5,'op_' || md5($1 || ':' || $2 || ':' || $3 || ':' || $4),'IN_PROGRESS',202,NULL) ON CONFLICT (user_id, method, request_path, idempotency_key) DO NOTHING RETURNING operation_id")
        .bind(user_id)
        .bind(method)
        .bind(path)
        .bind(key)
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .map_err(|error| error_response(StatusCode::SERVICE_UNAVAILABLE, "IDEMPOTENCY_STORE_UNAVAILABLE", &error.to_string()))?;
    if inserted.is_some() {
        return Ok(None);
    }
    let row = sqlx::query("SELECT request_hash, status, response_status, response_body FROM gateway.idempotency_records WHERE user_id=$1 AND method=$2 AND request_path=$3 AND idempotency_key=$4 AND expires_at > now()")
        .bind(user_id).bind(method).bind(path).bind(key).fetch_optional(pool).await
        .map_err(|error| error_response(StatusCode::SERVICE_UNAVAILABLE, "IDEMPOTENCY_STORE_UNAVAILABLE", &error.to_string()))?;
    let Some(row) = row else { return Ok(None) };
    let stored_hash: String = row.try_get("request_hash").map_err(|error| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IDEMPOTENCY_STORE_ERROR",
            &error.to_string(),
        )
    })?;
    if stored_hash != hash {
        return Err(error_response(
            StatusCode::CONFLICT,
            "IDEMPOTENCY_KEY_REUSED",
            "idempotency key was used with a different request",
        ));
    }
    let operation_status: String = row.try_get("status").map_err(|error| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IDEMPOTENCY_STORE_ERROR",
            &error.to_string(),
        )
    })?;
    if operation_status != "COMPLETED" {
        return Err(error_response(
            StatusCode::CONFLICT,
            "OPERATION_IN_PROGRESS",
            "the original operation is still being reconciled; retry with the same key",
        ));
    }
    let status: i32 = row.try_get("response_status").map_err(|error| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IDEMPOTENCY_STORE_ERROR",
            &error.to_string(),
        )
    })?;
    let body: Value = row
        .try_get::<Option<Value>, _>("response_body")
        .map_err(|error| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "IDEMPOTENCY_STORE_ERROR",
                &error.to_string(),
            )
        })?
        .ok_or_else(|| {
            error_response(
                StatusCode::CONFLICT,
                "OPERATION_IN_PROGRESS",
                "the original operation has no stored response yet",
            )
        })?;
    let status = StatusCode::from_u16(status as u16).unwrap_or(StatusCode::OK);
    Ok(Some((status, Json(body)).into_response()))
}

#[allow(clippy::too_many_arguments)]
async fn store_idempotency(
    pool: &PgPool,
    user_id: &str,
    method: &str,
    path: &str,
    key: &str,
    request: &Value,
    response: &Value,
    status: StatusCode,
) -> Result<(), Response> {
    sqlx::query("UPDATE gateway.idempotency_records SET status='COMPLETED', response_status=$6, response_body=$7, updated_at=now() WHERE user_id=$1 AND method=$2 AND request_path=$3 AND idempotency_key=$4 AND request_hash=$5")
        .bind(user_id).bind(method).bind(path).bind(key).bind(request_hash(request))
        .bind(status.as_u16() as i32).bind(response)
        .execute(pool).await
        .map(|_| ())
        .map_err(|error| error_response(StatusCode::SERVICE_UNAVAILABLE, "IDEMPOTENCY_STORE_UNAVAILABLE", &error.to_string()))
}

/// Stores a terminal 4xx outcome on the idempotency record so a retry with the same
/// key replays the same error instead of staying `IN_PROGRESS` until expiry. 5xx and
/// transient (408/429) outcomes are left for reconciliation: the downstream effect is unknown.
async fn finalize_idempotency(
    pool: &PgPool,
    user_id: &str,
    method: &str,
    path: &str,
    key: &str,
    request: &Value,
    response: Response,
) -> Response {
    let status = response.status();
    if !status.is_client_error()
        || status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
    {
        return response;
    }
    let (parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IDEMPOTENCY_STORE_ERROR",
            "failed to read response body",
        );
    };
    if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
        let _ = store_idempotency(pool, user_id, method, path, key, request, &value, status).await;
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

/// Maps NO/SHORT orders onto the single YES/LONG book (CM-05). A binary NO limit at `p`
/// is a YES order at `min + max - p` (100 - p on a 1..99 contract); a futures SHORT keeps
/// its price. `market` orders already hold a YES-book protection price and are not complemented.
fn normalize_order_side(
    side: i32,
    action: i32,
    price_ticks: i64,
    market: bool,
    min_price_ticks: i64,
    max_price_ticks: i64,
) -> (i32, i32, i64) {
    let flipped = if action == Action::Buy as i32 {
        Action::Sell as i32
    } else {
        Action::Buy as i32
    };
    if side == Side::No as i32 {
        let price = if market {
            price_ticks
        } else {
            min_price_ticks + max_price_ticks - price_ticks
        };
        (Side::Yes as i32, flipped, price)
    } else if side == Side::Short as i32 {
        (Side::Long as i32, flipped, price_ticks)
    } else {
        (side, action, price_ticks)
    }
}

fn side_value(value: &str) -> Option<i32> {
    match value.trim().to_ascii_uppercase().as_str() {
        "YES" => Some(Side::Yes as i32),
        "NO" => Some(Side::No as i32),
        "LONG" => Some(Side::Long as i32),
        "SHORT" => Some(Side::Short as i32),
        _ => None,
    }
}
fn action_value(value: &str) -> Option<i32> {
    match value.trim().to_ascii_uppercase().as_str() {
        "BUY" => Some(Action::Buy as i32),
        "SELL" => Some(Action::Sell as i32),
        _ => None,
    }
}

/// Limit price for a market order, on the YES book. A NO buy is a YES sell, so it takes YES
/// bids and its protection price is computed on that side of the YES book. The result is
/// already a YES-book price, which is why `normalize_order_side` does not complement it.
fn market_protection_price(
    side: i32,
    action: i32,
    contract: &Contract,
    snapshot: &BookSnapshot,
) -> Result<i64, String> {
    market_protection_book_price(side, action, contract, snapshot)
}

fn market_protection_book_price(
    side: i32,
    action: i32,
    contract: &Contract,
    snapshot: &BookSnapshot,
) -> Result<i64, String> {
    let action_is_buy = sarvex_me_client::is_buy(side, action);
    let best = if action_is_buy {
        snapshot.asks.first().map(|level| level.price_ticks)
    } else {
        snapshot.bids.first().map(|level| level.price_ticks)
    }
    .filter(|price| *price > 0)
    .ok_or_else(|| "market order requires a live opposite-side quote".to_owned())?;
    let min = contract.min_price_ticks.max(contract.lower_bound_ticks);
    let max = if contract.max_price_ticks > 0 {
        contract
            .max_price_ticks
            .min(contract.upper_bound_ticks.max(contract.max_price_ticks))
    } else {
        contract.upper_bound_ticks
    };
    let width = max
        .checked_sub(min)
        .filter(|value| *value > 0)
        .ok_or_else(|| "contract price band is invalid".to_owned())?;
    let tick = contract.tick_size.max(1);
    let protection = ((width + 19) / 20).max(tick);
    let raw = if action_is_buy {
        best.saturating_add(protection)
    } else {
        best.saturating_sub(protection)
    };
    let aligned = if action_is_buy {
        ((raw + tick - 1) / tick) * tick
    } else {
        (raw / tick) * tick
    };
    Ok(aligned.clamp(min, max))
}

fn tif_value(value: &str) -> i32 {
    match value.trim().to_ascii_uppercase().as_str() {
        "IOC" => TimeInForce::Ioc as i32,
        "FOK" => TimeInForce::Fok as i32,
        _ => TimeInForce::Gtc as i32,
    }
}
fn stp_value(value: &str) -> i32 {
    match value.trim().to_ascii_uppercase().as_str() {
        "TAKER_AT_CROSS" => SelfTradePreventionType::TakerAtCross as i32,
        "MAKER" => SelfTradePreventionType::Maker as i32,
        _ => SelfTradePreventionType::Unspecified as i32,
    }
}
fn state_value(value: &str) -> Option<i32> {
    // The numbers the responses use are accepted as well as the names.
    if let Ok(number) = value.trim().parse::<i32>() {
        return ContractState::try_from(number).ok().filter(|state| *state != ContractState::Unspecified).map(|state| state as i32);
    }
    match value.trim().to_ascii_uppercase().as_str() {
        "DRAFT" => Some(ContractState::Draft as i32),
        "LISTED" => Some(ContractState::Listed as i32),
        "OPEN" => Some(ContractState::Open as i32),
        "HALTED" => Some(ContractState::Halted as i32),
        "CLOSED" => Some(ContractState::Closed as i32),
        "RESOLVING" => Some(ContractState::Resolving as i32),
        "SETTLED" => Some(ContractState::Settled as i32),
        "CANCELLED" => Some(ContractState::Cancelled as i32),
        _ => None,
    }
}
/// Names used in `kind_name` (the filter also accepts SCALAR, FUTURE and the numbers 1 / 2).
fn kind_name(kind: i32) -> &'static str {
    match ContractKind::try_from(kind) {
        Ok(ContractKind::Binary) => "BINARY",
        Ok(ContractKind::Scalar) => "FUTURES",
        _ => "UNSPECIFIED",
    }
}
fn kind_value(value: &str) -> Option<i32> {
    match value.trim().to_ascii_uppercase().as_str() {
        "1" => Some(ContractKind::Binary as i32),
        "2" => Some(ContractKind::Scalar as i32),
        "BINARY" => Some(ContractKind::Binary as i32),
        "FUTURE" | "FUTURES" | "SCALAR" => Some(ContractKind::Scalar as i32),
        _ => None,
    }
}
fn order_status_value(value: &str) -> Option<i32> {
    Some(match value.trim().to_ascii_uppercase().as_str() {
        "PENDING" => OrderStatus::Pending,
        "OPEN" => OrderStatus::Open,
        "PARTIAL" => OrderStatus::Partial,
        "FILLED" => OrderStatus::Filled,
        "CANCELLED" => OrderStatus::Cancelled,
        "REJECTED" => OrderStatus::Rejected,
        "EXPIRED" => OrderStatus::Expired,
        _ => return None,
    } as i32)
}
fn parse_timestamp(value: &str) -> Result<Option<Timestamp>, ()> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map_err(|_| ())?
        .with_timezone(&Utc);
    Ok(Some(Timestamp {
        seconds: parsed.timestamp(),
        nanos: parsed.timestamp_subsec_nanos() as i32,
    }))
}
fn query_timestamp(value: Option<&str>, field: &str) -> Result<Option<Timestamp>, Response> {
    match value {
        Some(value) => parse_timestamp(value).map_err(|_| {
            error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                &format!("{field} must be RFC3339"),
            )
        }),
        None => Ok(None),
    }
}

fn contract_json(contract: &Contract) -> Value {
    json!({"ticker":contract.ticker,"event_ticker":contract.event_ticker,"series_ticker":contract.series_ticker,"kind":contract.kind,"kind_name":kind_name(contract.kind),"state_name":enum_name(ContractState::try_from(contract.state).ok()),"question":contract.question,"underlying":contract.underlying,"tick_size":contract.tick_size,"min_price_ticks":contract.min_price_ticks,"max_price_ticks":contract.max_price_ticks,"lower_bound_ticks":contract.lower_bound_ticks,"upper_bound_ticks":contract.upper_bound_ticks,"multiplier_micro_usdc":contract.multiplier_micro_usdc,"divider":contract.divider,"multiplier_micro_per_display_unit":contract.multiplier_micro_per_display_unit,"tick_value_micro":contract.tick_value_micro,"max_order_size":contract.max_order_size,"position_limit_per_user":contract.position_limit_per_user,"state":contract.state,"listed_at":timestamp_json(contract.listed_at.as_ref()),"open_at":timestamp_json(contract.open_at.as_ref()),"close_at":timestamp_json(contract.close_at.as_ref()),"expected_resolution_at":timestamp_json(contract.expected_resolution_at.as_ref()),"settlement_source":contract.settlement_source,"oracle_policy":contract.oracle_policy,"settlement_rule":contract.settlement_rule.as_ref().map(struct_json),"close_global_seq":contract.close_global_seq,"payoff_rule":contract.payoff_rule.as_ref().map(struct_json),"payout_ticks":contract.payout_ticks})
}
fn series_json(series: &Series) -> Value {
    json!({
        "series_ticker": series.series_ticker,
        "title": series.title,
        "description": series.description,
    })
}
fn event_json(event: &Event) -> Value {
    json!({
        "event_ticker": event.event_ticker,
        "series_ticker": event.series_ticker,
        "title": event.title,
        "description": event.description,
        "expected_resolution_at": timestamp_json(event.expected_resolution_at.as_ref()),
        "margin_model": event.margin_model,
        "outcome_kind": event.outcome_kind,
        "trading_halted": event.trading_halted,
        "outcome_grid": {
            "divider": event.outcome_divider,
            "step": event.outcome_step,
            "anchor": event.outcome_anchor,
            "min": event.outcome_min,
            "max": event.outcome_max,
        },
    })
}
fn resolution_json(resolution: &Resolution) -> Value {
    let finalized = resolution.status == sarvex_contracts::sarvex::v1::ResolutionStatus::Finalized as i32;
    // `outcome` is the final result, set only once the resolution is FINALIZED: the categorical
    // value when there is one, otherwise the numeric value. Before that it is null; a proposed
    // value is visible in numeric_value / categorical_value.
    let outcome = if !finalized {
        Value::Null
    } else if !resolution.categorical_value.is_empty() {
        json!(resolution.categorical_value)
    } else {
        json!(resolution.numeric_value)
    };
    json!({
        "event_ticker": resolution.event_ticker,
        "outcome": outcome,
        "numeric_value": resolution.numeric_value,
        "categorical_value": resolution.categorical_value,
        "status": enum_name(sarvex_contracts::sarvex::v1::ResolutionStatus::try_from(resolution.status).ok()),
        "attestations": resolution.attestations.iter().map(|attestation| json!({
            "attestor_id": attestation.attestor_id,
            "source": attestation.source,
            "numeric_value": attestation.numeric_value,
            "categorical_value": attestation.categorical_value,
            "observed_at": timestamp_json(attestation.observed_at.as_ref()),
        })).collect::<Vec<_>>(),
        "proposed_at": timestamp_json(resolution.proposed_at.as_ref()),
        "finalized_at": timestamp_json(resolution.finalized_at.as_ref()),
    })
}
fn settlement_json(settlement: &SettlementResult) -> Value {
    json!({
        "ticker": settlement.ticker,
        "settled_at": timestamp_json(settlement.settled_at.as_ref()),
        "winner_payout_per_contract_micro_usdc": settlement.winner_payout_per_contract_micro_usdc,
        "total_payout_micro_usdc": settlement.total_payout_micro_usdc,
        "positions_settled": settlement.positions_settled,
    })
}
fn order_json(order: &Order) -> Value {
    json!({"order_id":order.order_id,"client_order_id":order.client_order_id,"user_id":order.user_id,"ticker":order.ticker,"side":enum_name(Side::try_from(order.side).ok()),"action":enum_name(Action::try_from(order.action).ok()),"price_ticks":order.price_ticks,"count":order.count,"filled_count":order.filled_count,"remaining_count":order.remaining_count,"cancelled_count":order.cancelled_count,"expired_count":order.expired_count,"tif":enum_name(TimeInForce::try_from(order.tif).ok()),"post_only":order.post_only,"reduce_only":order.reduce_only,"stp":enum_name(SelfTradePreventionType::try_from(order.stp).ok()),"status":enum_name(OrderStatus::try_from(order.status).ok()),"created_at":timestamp_json(order.created_at.as_ref()),"updated_at":timestamp_json(order.updated_at.as_ref()),"expires_at":timestamp_json(order.expires_at.as_ref()),"hold_id":order.hold_id,"avg_fill_price_ticks":order.avg_fill_price_ticks})
}
fn rfq_json(rfq: &Rfq) -> Value {
    json!({
        "rfq_id": rfq.rfq_id,
        "client_rfq_id": rfq.client_rfq_id,
        "creator_user_id": rfq.creator_user_id,
        "ticker": rfq.ticker,
        "side": enum_name(Side::try_from(rfq.side).ok()),
        "action": enum_name(Action::try_from(rfq.action).ok()),
        "requested_count": rfq.requested_count,
        "expires_at": timestamp_json(rfq.expires_at.as_ref()),
        "status": enum_name(RfqStatus::try_from(rfq.status).ok()),
        "accepted_quote_id": rfq.accepted_quote_id,
        "created_at": timestamp_json(rfq.created_at.as_ref()),
        "updated_at": timestamp_json(rfq.updated_at.as_ref()),
    })
}
fn rfq_quote_json(quote: &RfqQuote) -> Value {
    json!({
        "quote_id": quote.quote_id,
        "rfq_id": quote.rfq_id,
        "maker_user_id": quote.maker_user_id,
        "bid_price_ticks": quote.bid_price_ticks,
        "offer_price_ticks": quote.offer_price_ticks,
        "available_count": quote.available_count,
        "expires_at": timestamp_json(quote.expires_at.as_ref()),
        "status": enum_name(RfqQuoteStatus::try_from(quote.status).ok()),
        "created_at": timestamp_json(quote.created_at.as_ref()),
        "updated_at": timestamp_json(quote.updated_at.as_ref()),
    })
}
fn fill_json(fill: &Fill) -> Value {
    json!({"fill_id":fill.fill_id,"order_id":fill.order_id,"ticker":fill.ticker,"price_ticks":fill.price_ticks,"count":fill.count,"aggressor_side":enum_name(Side::try_from(fill.aggressor_side).ok()),"fee_micro_usdc":fill.fee_micro_usdc,"ts":timestamp_json(fill.ts.as_ref()),"seq":fill.seq})
}
/// A fill as public market data (`GET /v1/markets/{ticker}/fills`). Anonymised: no user ids,
/// no order ids, no hold ids and no per-party fees, so a trade cannot be linked to an account or
/// to an order. Same fields as the `market_trade` WebSocket frame, plus each party's side and
/// action. Account-level detail stays on the authenticated `/v1/account/fills`.
fn public_fill_json(fill: &sarvex_contracts::sarvex::v1::FillRecord) -> Value {
    let (yes_price, no_price) = outcome_prices_json(fill.maker_side, fill.taker_side, fill.price_ticks);
    json!({
        "fill_id": fill.fill_id,
        "ticker": fill.ticker,
        "global_seq": fill.global_seq,
        "contract_seq": fill.contract_seq,
        "maker_side": enum_name(Side::try_from(fill.maker_side).ok()),
        "maker_action": enum_name(Action::try_from(fill.maker_action).ok()),
        "taker_side": enum_name(Side::try_from(fill.taker_side).ok()),
        "taker_action": enum_name(Action::try_from(fill.taker_action).ok()),
        "price_ticks": fill.price_ticks,
        "yes_price_ticks": yes_price,
        "no_price_ticks": no_price,
        "count": fill.count,
        "aggressor_side": enum_name(Side::try_from(fill.aggressor_side).ok()),
        "ts": timestamp_json(fill.ts.as_ref()),
    })
}
fn private_fill_record_json(
    fill: &sarvex_contracts::sarvex::v1::FillRecord,
    user_id: &str,
) -> Option<Value> {
    let (role, order_id, side, action, fee_micro_usdc) = if fill.maker_user_id == user_id {
        (
            "MAKER",
            &fill.maker_order_id,
            fill.maker_side,
            fill.maker_action,
            fill.maker_fee_micro_usdc,
        )
    } else if fill.taker_user_id == user_id {
        (
            "TAKER",
            &fill.taker_order_id,
            fill.taker_side,
            fill.taker_action,
            fill.taker_fee_micro_usdc,
        )
    } else {
        return None;
    };
    let (yes_price, no_price) = outcome_prices_json(fill.maker_side, fill.taker_side, fill.price_ticks);
    Some(json!({
        "fill_id": fill.fill_id,
        "ticker": fill.ticker,
        "global_seq": fill.global_seq,
        "contract_seq": fill.contract_seq,
        "order_id": order_id,
        "role": role,
        "side": enum_name(Side::try_from(side).ok()),
        "action": enum_name(Action::try_from(action).ok()),
        "price_ticks": fill.price_ticks,
        "yes_price_ticks": yes_price,
        "no_price_ticks": no_price,
        // What this user paid or received per contract, in their side's terms.
        "outcome_price_ticks": if side == Side::No as i32 { sarvex_me_client::BINARY_PAYOUT_TICKS - fill.price_ticks } else { fill.price_ticks },
        "count": fill.count,
        "aggressor_side": enum_name(Side::try_from(fill.aggressor_side).ok()),
        "fee_micro_usdc": fee_micro_usdc,
        "ts": timestamp_json(fill.ts.as_ref()),
    }))
}
fn balance_json(balance: &Balance) -> Value {
    json!({"user_id":balance.user_id,"cash_micro_usdc":balance.cash_micro_usdc,"held_micro_usdc":balance.held_micro_usdc,"total_micro_usdc":balance.total_micro_usdc})
}
fn checked_position_sum(mut values: impl Iterator<Item = i64>) -> Result<i64, Response> {
    values.try_fold(0_i64, |total, value| {
        total.checked_add(value).ok_or_else(|| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "NUMERIC_OVERFLOW",
                "position P&L exceeds supported range",
            )
        })
    })
}
fn checked_position_cost(
    positions: &[sarvex_contracts::sarvex::v1::UserPosition],
) -> Result<i64, Response> {
    let total = positions.iter().try_fold(0_i128, |total, position| {
        let cost =
            i128::from(position.net_qty).abs() * i128::from(position.avg_cost_micro_usdc).abs();
        total.checked_add(cost).ok_or_else(|| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "NUMERIC_OVERFLOW",
                "position cost exceeds supported range",
            )
        })
    })?;
    i64::try_from(total).map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NUMERIC_OVERFLOW",
            "position cost exceeds supported range",
        )
    })
}
fn user_limits_json(limits: &UserLimits) -> Value {
    json!({
        "user_id": limits.user_id,
        "kyc_tier": limits.kyc_tier,
        "max_order_size_micro_usdc": limits.max_order_size_micro_usdc,
        "daily_loss_limit_micro_usdc": limits.daily_loss_limit_micro_usdc,
        "per_contract_position_limit": limits.per_contract_position_limit,
    })
}
fn history_entry_json(entry: &sarvex_contracts::sarvex::v1::LedgerEntryRecord) -> Value {
    json!({"tx_id":entry.tx_id,"account_code":entry.account_code,"direction":entry.direction,"amount_micro_usdc":entry.amount_micro_usdc,"running_balance_micro_usdc":entry.running_balance_micro_usdc,"reason_code":entry.reason_code,"posted_at":timestamp_json(entry.posted_at.as_ref()),"memo":entry.memo})
}
fn position_json(position: &sarvex_contracts::sarvex::v1::UserPosition) -> Value {
    json!({"user_id":position.user_id,"ticker":position.ticker,"net_qty":position.net_qty,"avg_cost_micro_usdc":position.avg_cost_micro_usdc,"realized_pnl_micro_usdc":position.realized_pnl_micro_usdc,"unrealized_pnl_micro_usdc":position.unrealized_pnl_micro_usdc,"updated_at":timestamp_json(position.updated_at.as_ref()),"last_global_seq":position.last_global_seq})
}
fn book_snapshot_json(snapshot: &BookSnapshot) -> Value {
    json!({
        "ticker": snapshot.ticker,
        "seq": snapshot.seq,
        "book_seq": snapshot.book_seq,
        "ts": timestamp_json(snapshot.ts.as_ref()),
        "bids": snapshot.bids.iter().map(book_level_json).collect::<Vec<_>>(),
        "asks": snapshot.asks.iter().map(book_level_json).collect::<Vec<_>>(),
    })
}
/// Kalshi-style view of a binary book: YES bids and NO bids, each best first,
/// with the asks they imply. There is one book underneath: a YES ask at p is a
/// NO bid at 100 − p, so `no` is the YES asks seen from the NO side. The plain
/// `bids` / `asks` (YES terms) stay for existing clients.
fn add_outcome_books(body: &mut Value, snapshot: &BookSnapshot) {
    let payout = sarvex_me_client::BINARY_PAYOUT_TICKS;
    let no_bids: Vec<Value> = snapshot
        .asks
        .iter()
        .map(|level| {
            json!({
                "price_ticks": payout - level.price_ticks,
                "total_qty": level.total_qty,
                "order_count": level.order_count,
            })
        })
        .collect();
    let yes_bid = snapshot.bids.first().map(|level| level.price_ticks);
    let no_bid = snapshot.asks.first().map(|level| payout - level.price_ticks);
    body["yes"] = Value::Array(snapshot.bids.iter().map(book_level_json).collect());
    body["no"] = Value::Array(no_bids);
    body["best"] = json!({
        "yes_bid": yes_bid,
        "yes_ask": no_bid.map(|bid| payout - bid),
        "no_bid": no_bid,
        "no_ask": yes_bid.map(|bid| payout - bid),
    });
}

/// YES and NO prices of a fill. Fills carry the YES-book price; binaries are
/// recognised by their YES/NO sides.
fn outcome_prices_json(maker_side: i32, taker_side: i32, yes_price: i64) -> (Value, Value) {
    let binary = matches!(maker_side, 1 | 2) || matches!(taker_side, 1 | 2);
    if binary {
        (
            json!(yes_price),
            json!(sarvex_me_client::BINARY_PAYOUT_TICKS - yes_price),
        )
    } else {
        (Value::Null, Value::Null)
    }
}

fn book_level_json(level: &sarvex_contracts::sarvex::v1::PriceLevel) -> Value {
    json!({
        "price_ticks": level.price_ticks,
        "total_qty": level.total_qty,
        "order_count": level.order_count,
    })
}
fn enum_name<T: std::fmt::Debug>(value: Option<T>) -> String {
    value
        .map(|value| format!("{value:?}").to_ascii_uppercase())
        .unwrap_or_else(|| "UNSPECIFIED".to_owned())
}
fn timestamp_json(value: Option<&Timestamp>) -> Option<String> {
    value
        .and_then(|value| DateTime::<Utc>::from_timestamp(value.seconds, value.nanos as u32))
        .map(|value| value.to_rfc3339())
}
fn struct_json(value: &prost_types::Struct) -> Value {
    Value::Object(
        value
            .fields
            .iter()
            .map(|(key, value)| (key.clone(), prost_value_json(value)))
            .collect(),
    )
}
fn prost_value_json(value: &prost_types::Value) -> Value {
    match value.kind.as_ref() {
        Some(prost_types::value::Kind::NullValue(_)) | None => Value::Null,
        Some(prost_types::value::Kind::NumberValue(value)) => json!(value),
        Some(prost_types::value::Kind::StringValue(value)) => json!(value),
        Some(prost_types::value::Kind::BoolValue(value)) => json!(value),
        Some(prost_types::value::Kind::StructValue(value)) => struct_json(value),
        Some(prost_types::value::Kind::ListValue(value)) => {
            Value::Array(value.values.iter().map(prost_value_json).collect())
        }
    }
}
fn grpc_error(error: tonic::Status) -> Response {
    // The router refusing because of the exchange mode: `Unavailable("<CODE>: <message>")`.
    if error.code() == Code::Unavailable {
        if let Some((code, message)) = error.message().split_once(": ") {
            if code.starts_with("EXCHANGE_") {
                return error_response(StatusCode::SERVICE_UNAVAILABLE, code, message);
            }
        }
    }
    let status = match error.code() {
        Code::InvalidArgument => StatusCode::BAD_REQUEST,
        Code::Unauthenticated => StatusCode::UNAUTHORIZED,
        Code::PermissionDenied => StatusCode::FORBIDDEN,
        Code::NotFound => StatusCode::NOT_FOUND,
        Code::AlreadyExists => StatusCode::CONFLICT,
        Code::DeadlineExceeded => StatusCode::GATEWAY_TIMEOUT,
        Code::Unimplemented => StatusCode::NOT_IMPLEMENTED,
        _ => StatusCode::BAD_GATEWAY,
    };
    error_response(
        status,
        &format!("{:?}", error.code()).to_ascii_uppercase(),
        error.message(),
    )
}

fn order_rejection_status(code: &str) -> StatusCode {
    match code {
        "" => StatusCode::OK,
        "UPSTREAM_NOT_FOUND" => StatusCode::BAD_REQUEST,
        "ME_QUEUE_FULL" | "ME_CORE_UNAVAILABLE" => StatusCode::BAD_GATEWAY,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn me_core_error(error: MeCoreError) -> Response {
    match error {
        MeCoreError::Status(status) => grpc_error(*status),
        MeCoreError::OutcomeUnknown | MeCoreError::Transport(_) => error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "ME_CORE_UNAVAILABLE",
            &error.to_string(),
        ),
    }
}
fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    let mut response = (
        status,
        Json(json!({"error":{"code":code,"message":message}})),
    )
        .into_response();
    // Lets the admin error counters read the code without parsing the body.
    response.extensions_mut().insert(admin_sync::ErrorCode(code.to_owned()));
    response
}
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn google_claims_are_checked() {
        let good = json!({"aud":"cid","iss":"https://accounts.google.com","exp":"2000","email":"A@B.com","email_verified":"true","name":"Ann"});
        assert_eq!(check_google_claims(&good, "cid", 1000).unwrap().0, "a@b.com");
        assert!(check_google_claims(&good, "other", 1000).is_err());
        assert!(check_google_claims(&good, "cid", 3000).is_err());
        let mut unverified = good.clone();
        unverified["email_verified"] = json!("false");
        assert!(check_google_claims(&unverified, "cid", 1000).is_err());
        let mut forged = good.clone();
        forged["iss"] = json!("evil.com");
        assert!(check_google_claims(&forged, "cid", 1000).is_err());
        assert!(check_google_claims(&good, "", 1000).is_err());
    }

    #[test]
    fn normalizes_no_and_short_onto_the_yes_long_book() {
        let buy = Action::Buy as i32;
        let sell = Action::Sell as i32;
        // NO BUY at 20 is YES SELL at 80.
        assert_eq!(
            normalize_order_side(Side::No as i32, buy, 20, false, 1, 99),
            (Side::Yes as i32, sell, 80)
        );
        // NO SELL at 35 is YES BUY at 65.
        assert_eq!(
            normalize_order_side(Side::No as i32, sell, 35, false, 1, 99),
            (Side::Yes as i32, buy, 65)
        );
        // Market orders carry a YES-book price already.
        assert_eq!(
            normalize_order_side(Side::No as i32, buy, 12, true, 1, 99),
            (Side::Yes as i32, sell, 12)
        );
        // SHORT keeps its price; YES and LONG are untouched.
        assert_eq!(
            normalize_order_side(Side::Short as i32, sell, 500, false, 0, 1000),
            (Side::Long as i32, buy, 500)
        );
        assert_eq!(
            normalize_order_side(Side::Yes as i32, buy, 40, false, 1, 99),
            (Side::Yes as i32, buy, 40)
        );
        assert_eq!(
            normalize_order_side(Side::Long as i32, sell, 40, false, 0, 100),
            (Side::Long as i32, sell, 40)
        );
    }

    use super::*;

    #[test]
    fn pending_resolution_has_the_documented_shape() {
        let value = pending_resolution_json("XEV-STD-ECO-01");
        assert_eq!(value["status"], "PENDING");
        assert!(value["outcome"].is_null());
        assert_eq!(value["attestations"], json!([]));
        assert!(resolution_missing(&tonic::Status::not_found("resolution not found")));
        assert!(resolution_missing(&tonic::Status::internal("resolution not found")), "older oracle builds");
        assert!(!resolution_missing(&tonic::Status::internal("database down")));
        assert!(!resolution_missing(&tonic::Status::unavailable("oracle restarting")));
    }

    #[test]
    fn outcome_is_set_only_when_finalized() {
        use sarvex_contracts::sarvex::v1::ResolutionStatus;
        let proposed = Resolution { event_ticker: "E".into(), categorical_value: "YES".into(), status: ResolutionStatus::Proposed as i32, ..Default::default() };
        assert!(resolution_json(&proposed)["outcome"].is_null());
        assert_eq!(resolution_json(&proposed)["categorical_value"], "YES", "the proposed value stays visible");
        let finalized = Resolution { status: ResolutionStatus::Finalized as i32, ..proposed.clone() };
        assert_eq!(resolution_json(&finalized)["outcome"], "YES");
        let numeric = Resolution { event_ticker: "E".into(), numeric_value: 425, status: ResolutionStatus::Finalized as i32, ..Default::default() };
        assert_eq!(resolution_json(&numeric)["outcome"], 425);
    }

    #[test]
    fn market_filters_accept_names_and_numbers() {
        assert_eq!(kind_value("binary"), Some(1));
        assert_eq!(kind_value("1"), Some(1));
        assert_eq!(kind_value("FUTURES"), Some(2));
        assert_eq!(kind_value("scalar"), Some(2));
        assert_eq!(kind_value("2"), Some(2));
        assert_eq!(kind_value("3"), None);
        assert_eq!(state_value("OPEN"), Some(3));
        assert_eq!(state_value("3"), Some(3));
        assert_eq!(state_value("8"), Some(8));
        assert_eq!(state_value("0"), None, "0 is not a state");
        assert_eq!(state_value("9"), None);
        assert_eq!(state_value("opn"), None, "a typo is an error, not 'every state'");
        assert_eq!(kind_name(1), "BINARY");
        assert_eq!(kind_name(2), "FUTURES");
        let contract = Contract { kind: 2, state: 3, ..Default::default() };
        let value = contract_json(&contract);
        assert_eq!((value["kind"].clone(), value["kind_name"].clone()), (json!(2), json!("FUTURES")), "number kept, name added");
        assert_eq!((value["state"].clone(), value["state_name"].clone()), (json!(3), json!("OPEN")));
    }

    #[test]
    fn public_fills_are_anonymised() {
        let fill = sarvex_contracts::sarvex::v1::FillRecord {
            fill_id: "fill-1".into(),
            ticker: "SX-A".into(),
            global_seq: 8201,
            contract_seq: 421,
            maker_order_id: "ord-maker".into(),
            taker_order_id: "ord-taker".into(),
            maker_user_id: "alice".into(),
            taker_user_id: "bob".into(),
            maker_hold_id: "hold-maker".into(),
            taker_hold_id: "hold-taker".into(),
            maker_side: Side::Yes as i32,
            maker_action: Action::Buy as i32,
            taker_side: Side::Yes as i32,
            taker_action: Action::Sell as i32,
            price_ticks: 51,
            count: 10,
            aggressor_side: Side::Yes as i32,
            maker_fee_micro_usdc: 7,
            taker_fee_micro_usdc: 9,
            ..Default::default()
        };
        let value = public_fill_json(&fill);
        let text = value.to_string();
        for secret in ["alice", "bob", "ord-maker", "ord-taker", "hold-maker", "hold-taker"] {
            assert!(!text.contains(secret), "public fill leaks {secret}: {text}");
        }
        for field in ["maker_order_id", "taker_order_id", "maker_user_id", "taker_user_id", "maker_hold_id", "taker_hold_id", "maker_fee_micro_usdc", "taker_fee_micro_usdc"] {
            assert!(value.get(field).is_none(), "public fill has {field}");
        }
        assert_eq!(value["fill_id"], "fill-1");
        assert_eq!(value["price_ticks"], 51);
        assert_eq!(value["count"], 10);
        assert_eq!(value["taker_action"], "SELL", "the website's trade tape reads taker_action");
        assert_eq!(value["yes_price_ticks"], 51);
        assert_eq!(value["no_price_ticks"], 49);
    }
    use axum::http::HeaderValue;

    fn level(price: i64, qty: i64) -> sarvex_contracts::sarvex::v1::PriceLevel {
        sarvex_contracts::sarvex::v1::PriceLevel {
            price_ticks: price,
            total_qty: qty,
            order_count: 1,
        }
    }

    #[test]
    fn binary_books_show_yes_bids_and_no_bids_like_kalshi() {
        let snapshot = BookSnapshot {
            ticker: "T".into(),
            seq: 3,
            ts: None,
            bids: vec![level(42, 5), level(40, 2)],
            asks: vec![level(44, 7), level(47, 1)],
            book_seq: 3,
        };
        let mut body = book_snapshot_json(&snapshot);
        add_outcome_books(&mut body, &snapshot);
        assert_eq!(body["yes"][0]["price_ticks"], 42);
        // YES asks 44 and 47 are NO bids 56 and 53, best first.
        assert_eq!(body["no"][0]["price_ticks"], 56);
        assert_eq!(body["no"][0]["total_qty"], 7);
        assert_eq!(body["no"][1]["price_ticks"], 53);
        assert_eq!(body["best"], json!({"yes_bid": 42, "yes_ask": 44, "no_bid": 56, "no_ask": 58}));
        // The YES-terms view is unchanged.
        assert_eq!(body["asks"][0]["price_ticks"], 44);
    }

    fn binary_contract() -> Contract {
        Contract {
            kind: ContractKind::Binary as i32,
            tick_size: 1,
            min_price_ticks: 1,
            max_price_ticks: 99,
            lower_bound_ticks: 1,
            upper_bound_ticks: 99,
            ..Default::default()
        }
    }

    #[test]
    fn market_orders_on_no_are_protected_on_the_side_they_take() {
        let snapshot = BookSnapshot {
            ticker: "T".into(),
            seq: 1,
            ts: None,
            bids: vec![level(42, 5)],
            asks: vec![level(44, 7)],
            book_seq: 1,
        };
        let contract = binary_contract();
        // Buying YES lifts the 44 ask: limit 44 + 5 = 49.
        assert_eq!(market_protection_price(Side::Yes as i32, Action::Buy as i32, &contract, &snapshot), Ok(49));
        // Buying NO hits the YES 42 bid (= NO ask 58): the YES-book limit is 37.
        let buy_no = market_protection_price(Side::No as i32, Action::Buy as i32, &contract, &snapshot);
        assert_eq!(buy_no, Ok(37));
        // Selling NO lifts the YES 44 ask (= NO bid 56): the YES-book limit is 49.
        let sell_no = market_protection_price(Side::No as i32, Action::Sell as i32, &contract, &snapshot);
        assert_eq!(sell_no, Ok(49));
        // The gateway then routes them as a YES sell at 37 and a YES buy at 49, with the price unchanged.
        assert_eq!(
            normalize_order_side(Side::No as i32, Action::Buy as i32, buy_no.unwrap(), true, 1, 99),
            (Side::Yes as i32, Action::Sell as i32, 37)
        );
        assert_eq!(
            normalize_order_side(Side::No as i32, Action::Sell as i32, sell_no.unwrap(), true, 1, 99),
            (Side::Yes as i32, Action::Buy as i32, 49)
        );
    }

    #[test]
    fn fills_report_both_outcome_prices_for_binaries_only() {
        assert_eq!(outcome_prices_json(1, 2, 60), (json!(60), json!(40)));
        assert_eq!(outcome_prices_json(3, 4, 450), (Value::Null, Value::Null));
    }

    #[test]
    fn demo_token_round_trips_user_identity() {
        let auth = Authenticator::from_env().expect("demo auth config");
        let token = auth.issue("user_42", "trader").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        assert_eq!(authenticated_user(&headers, &auth).unwrap(), "user_42");
    }

    #[test]
    fn mutation_header_is_required() {
        let headers = HeaderMap::new();
        assert!(required_header(&headers, "idempotency-key").is_err());
    }

    #[test]
    fn order_input_mappings_preserve_contract_enums() {
        assert_eq!(side_value("yes"), Some(Side::Yes as i32));
        assert_eq!(action_value("SELL"), Some(Action::Sell as i32));
        assert_eq!(tif_value("IOC"), TimeInForce::Ioc as i32);
        assert_eq!(stp_value("maker"), SelfTradePreventionType::Maker as i32);
    }

    #[test]
    fn account_risk_aggregation_is_integer_and_signed() {
        let positions = vec![
            sarvex_contracts::sarvex::v1::UserPosition {
                net_qty: 3,
                avg_cost_micro_usdc: 12,
                realized_pnl_micro_usdc: 7,
                unrealized_pnl_micro_usdc: -2,
                ..Default::default()
            },
            sarvex_contracts::sarvex::v1::UserPosition {
                net_qty: -2,
                avg_cost_micro_usdc: 20,
                realized_pnl_micro_usdc: -4,
                unrealized_pnl_micro_usdc: 5,
                ..Default::default()
            },
        ];

        assert_eq!(
            checked_position_sum(positions.iter().map(|p| p.realized_pnl_micro_usdc)).ok(),
            Some(3)
        );
        assert_eq!(
            checked_position_sum(positions.iter().map(|p| p.unrealized_pnl_micro_usdc)).ok(),
            Some(3)
        );
        assert_eq!(checked_position_cost(&positions).ok(), Some(76));
    }
}
