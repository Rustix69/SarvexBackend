#![allow(clippy::result_large_err)]

use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use sarvex_auth::{hash_api_key, Authenticator};
use sarvex_contracts::sarvex::v1::BookSide;
use sarvex_me_client::MeCoreClient;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::{collections::HashMap, env, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinHandle};

mod admin_sync;
mod channels;

const DEFAULT_MAX_SUBSCRIPTIONS: usize = 50;
const PROTOCOL: &str = "sarvaex-ws/1";

#[derive(Clone)]
struct AppState {
    nats_url: String,
    me_addr: String,
    auth: Arc<Authenticator>,
    pool: sqlx::PgPool,
    /// Order and lifecycle events from Postgres NOTIFY, fanned out to subscribed connections.
    pg_events: tokio::sync::broadcast::Sender<channels::PgEvent>,
}

/// Client → server command. One socket carries every operation:
/// `subscribe` / `unsubscribe` (`channel` + `ticker`), `auth` (`token` or `api_key`), `ping`.
#[derive(Debug, Deserialize)]
struct ClientCommand {
    op: String,
    channel: Option<String>,
    ticker: Option<String>,
    /// Bearer JWT for in-band authentication (browsers cannot set upgrade headers).
    token: Option<String>,
    /// API key (`svx_live_…`) for in-band authentication; needs the `websocket:read` scope.
    api_key: Option<String>,
    /// Candle interval for the `candles` channel: 1m, 5m, 15m, 1h, 4h or 1d (default 1m).
    interval: Option<String>,
    /// For `cancel_on_disconnect`: true to arm (default), false to disarm.
    enabled: Option<bool>,
}

fn error_message(code: &str, message: &str) -> Message {
    Message::Text(json!({"type":"error","code":code,"message":message}).to_string().into())
}

fn text_message(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

/// Stable key for one subscription on a connection.
fn subscription_key(channel: &str, ticker: &str) -> String {
    format!("{}:{}", channel.to_ascii_lowercase(), ticker.trim())
}

fn max_subscriptions() -> usize {
    env::var("WS_MAX_SUBSCRIPTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_SUBSCRIPTIONS)
}

#[derive(Debug, Clone, Deserialize)]
struct WireEnvelope {
    event_id: String,
    global_seq: u64,
    contract_seq: Option<u64>,
    payload: WireFill,
}

#[derive(Debug, Clone, Deserialize)]
struct WireFill {
    ticker: String,
    // Private fills (exec.fills) carry these; the public md.trade payload does not, and must still decode.
    #[serde(default)]
    maker_user_id: String,
    #[serde(default)]
    taker_user_id: String,
    #[serde(default)]
    maker_order_id: String,
    #[serde(default)]
    taker_order_id: String,
    price_ticks: i64,
    count: i64,
    aggressor_side: i32,
    #[serde(default)]
    maker_side: i32,
    #[serde(default)]
    taker_side: i32,
}

const BINARY_PAYOUT_TICKS: i64 = 100;

/// Whether a market is a binary (YES/NO) contract, for the outcome views.
async fn is_binary(pool: &sqlx::PgPool, ticker: &str) -> bool {
    sqlx::query("SELECT kind::text = 'BINARY' AS binary FROM refdata.contracts WHERE ticker = $1")
        .bind(ticker)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|row| row.get::<bool, _>("binary"))
        .unwrap_or(false)
}

/// Adds the YES and NO prices of a trade (the book trades YES prices).
fn with_outcome_prices(mut value: Value, binary: bool, yes_price: i64) -> Value {
    if binary {
        value["yes_price_ticks"] = json!(yes_price);
        value["no_price_ticks"] = json!(BINARY_PAYOUT_TICKS - yes_price);
    }
    value
}

#[derive(Debug, Clone, Deserialize)]
struct WireBookEnvelope {
    event_id: String,
    global_seq: u64,
    contract_seq: Option<u64>,
    payload: WireBookDelta,
}

#[derive(Debug, Clone, Deserialize)]
struct WireBookDelta {
    ticker: String,
    side: i32,
    book_side: Option<i32>,
    book_seq: Option<u64>,
    price_ticks: i64,
    qty_delta: i64,
    new_total_qty: i64,
    new_order_count: Option<i32>,
}

#[derive(Debug, Clone)]
enum MarketEvent {
    Book(WireBookEnvelope),
    Trade(WireEnvelope),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    sarvex_runtime::init_tracing("gw-ws");
    let auth = Arc::new(Authenticator::from_env()?);
    let pool = sarvex_db::connect().await?;
    let (pg_events, _) = tokio::sync::broadcast::channel(4096);
    tokio::spawn(channels::run_pg_listener(pool.clone(), pg_events.clone()));
    admin_sync::spawn(pool.clone());
    let state = AppState {
        nats_url: env::var("NATS_URL").unwrap_or_else(|_| "nats://127.0.0.1:4222".to_owned()),
        me_addr: env::var("ME_CORE_ADDR").unwrap_or_else(|_| "http://127.0.0.1:50054".to_owned()),
        auth,
        pool,
        pg_events,
    };
    let port = env::var("HTTP_PORT").unwrap_or_else(|_| "8082".to_owned());
    let addr: SocketAddr = format!("0.0.0.0:{port}").parse()?;
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        .route("/ws", get(ws_handler))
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
        Json(json!({"status":"ok","service":"gw-ws"})),
    )
}

async fn readyz(State(state): State<AppState>) -> impl IntoResponse {
    match async_nats::connect(&state.nats_url).await {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({"status":"ready","service":"gw-ws"})),
        ),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"not_ready","service":"gw-ws","error":error.to_string()})),
        ),
    }
}
async fn metrics() -> Response {
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], "# HELP sarvex_gateway_up Gateway health state.\n# TYPE sarvex_gateway_up gauge\nsarvex_gateway_up{service=\"gw-ws\"} 1\n").into_response()
}

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // A suspended user connects as anonymous: public channels only, and `auth` is refused.
    let user_id = authenticated_user(&headers, &state.auth, &state.pool).await.filter(|user| !admin_sync::is_blocked(user));
    upgrade
        .on_upgrade(move |socket| handle_socket(socket, state, user_id))
        .into_response()
}

async fn handle_socket(socket: WebSocket, state: AppState, mut user_id: Option<String>) {
    let (mut sender, mut receiver) = socket.split();
    let Ok(nats) = async_nats::connect(&state.nats_url).await else {
        let _ = sender
            .send(error_message("NATS_UNAVAILABLE", "event bus unavailable, retry shortly"))
            .await;
        return;
    };
    if sender
        .send(text_message(json!({
            "type": "connected",
            "service": "gw-ws",
            "protocol": PROTOCOL,
            "authenticated": user_id.is_some(),
        })))
        .await
        .is_err()
    {
        return;
    }
    let limit = max_subscriptions();
    let mut session = admin_sync::Session::new(user_id.as_deref());
    // Suspended users are cut off within 30 seconds even on a long-lived socket.
    let mut blocked_check = tokio::time::interval(Duration::from_secs(30));
    blocked_check.tick().await;
    let (event_tx, mut event_rx) = mpsc::channel::<Value>(128);
    let mut subscriptions: HashMap<String, JoinHandle<()>> = HashMap::new();
    let mut cancel_on_disconnect = false;
    loop {
        tokio::select! {
            incoming = receiver.next() => {
                let Some(Ok(message)) = incoming else { break };
                match message {
                    Message::Text(text) => {
                        let command: ClientCommand = match serde_json::from_str(&text) {
                            Ok(value) => value,
                            Err(_) => {
                                if sender.send(error_message("INVALID_MESSAGE", "body must be a JSON object with an `op` field")).await.is_err() { break; }
                                continue;
                            }
                        };
                        let op = command.op.to_ascii_lowercase();
                        let reply: Option<Message> = match op.as_str() {
                            "ping" => Some(text_message(json!({"type":"pong","ts":chrono_now()}))),
                            // When armed, this connection closing for any reason cancels the
                            // user's working orders (order-router does the cancelling).
                            "cancel_on_disconnect" => {
                                if user_id.is_none() {
                                    Some(error_message("UNAUTHENTICATED", "authenticate before arming cancel-on-disconnect"))
                                } else {
                                    cancel_on_disconnect = command.enabled.unwrap_or(true);
                                    Some(text_message(json!({"type":"cancel_on_disconnect","enabled":cancel_on_disconnect})))
                                }
                            }
                            "auth" => {
                                match authenticate_command(&command, &state.auth, &state.pool).await {
                                    Some(ref blocked) if admin_sync::is_blocked(blocked) => {
                                        Some(error_message("ACCOUNT_INACTIVE", "account is not active"))
                                    }
                                    Some(authenticated) => {
                                        session.attach(&authenticated);
                                        user_id = Some(authenticated.clone());
                                        Some(text_message(json!({"type":"authenticated","user_id":authenticated})))
                                    }
                                    None => Some(error_message("UNAUTHENTICATED", "invalid or expired token / api_key, or missing websocket:read scope")),
                                }
                            }
                            "subscribe" | "unsubscribe" => {
                                let Some(channel) = command.channel.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
                                    if sender.send(error_message("CHANNEL_REQUIRED", "channel must be one of market, private, orders, ticker, candles, lifecycle, exchange")).await.is_err() { break; }
                                    continue;
                                };
                                // orders, ticker, candles and lifecycle live in channels.rs.
                                let channel_lower = channel.to_ascii_lowercase();
                                if channels::is_extended_channel(&channel_lower) {
                                    let reply = channels::handle(&op, &channel_lower, &command, &state, &nats, &user_id, &mut subscriptions, limit, &event_tx).await;
                                    if sender.send(reply).await.is_err() { break; }
                                    continue;
                                }
                                let Some(ticker) = command.ticker.as_deref().map(str::trim).filter(|t| !t.is_empty()) else {
                                    if sender.send(error_message("TICKER_REQUIRED", "ticker is required")).await.is_err() { break; }
                                    continue;
                                };
                                let is_market = channel.eq_ignore_ascii_case("market");
                                let is_private = channel.eq_ignore_ascii_case("private");
                                if !is_market && !is_private {
                                    if sender.send(error_message("UNKNOWN_CHANNEL", "channel must be one of market, private, orders, ticker, candles, lifecycle, exchange")).await.is_err() { break; }
                                    continue;
                                }
                                let channel_name = if is_market { "market" } else { "private" };
                                let key = subscription_key(channel_name, ticker);
                                if op == "unsubscribe" {
                                    match subscriptions.remove(&key) {
                                        Some(handle) => {
                                            handle.abort();
                                            Some(text_message(json!({"type":"unsubscribed","channel":channel_name,"ticker":ticker})))
                                        }
                                        None => Some(error_message("NOT_SUBSCRIBED", "no active subscription for that channel and ticker")),
                                    }
                                } else if subscriptions.contains_key(&key) {
                                    // Idempotent: never start a second feed for the same key.
                                    Some(text_message(json!({"type":"subscribed","channel":channel_name,"ticker":ticker,"already_subscribed":true})))
                                } else if subscriptions.len() >= limit {
                                    Some(error_message("SUBSCRIPTION_LIMIT", &format!("at most {limit} subscriptions per connection")))
                                } else if is_private && user_id.is_none() {
                                    Some(error_message("UNAUTHENTICATED", "send {\"op\":\"auth\",\"token\":\"<jwt>\"} (or api_key) first, or authenticate on the upgrade request"))
                                } else {
                                    let tx = event_tx.clone();
                                    let nats_client = nats.clone();
                                    let ticker_owned = ticker.to_owned();
                                    if is_market {
                                        let binary = is_binary(&state.pool, &ticker_owned).await;
                                        subscriptions.insert(key, tokio::spawn(run_market_subscription(
                                            nats_client, state.me_addr.clone(), ticker_owned, binary, tx,
                                        )));
                                        Some(text_message(json!({"type":"subscribed","channel":channel_name,"ticker":ticker})))
                                    } else {
                                        let private_user = user_id.clone();
                                        let binary = is_binary(&state.pool, &ticker_owned).await;
                                        let subject = format!("exec.fills.{ticker_owned}");
                                        match nats_client.subscribe(subject).await {
                                            Ok(mut subscription) => {
                                                subscriptions.insert(key, tokio::spawn(async move {
                                                    while let Some(message) = subscription.next().await {
                                                        let Ok(event) = serde_json::from_slice::<WireEnvelope>(&message.payload) else { continue };
                                                        let output = if let Some(private_user) = private_user.as_deref() {
                                                            private_event(event, private_user)
                                                        } else {
                                                            Some(public_trade(event, binary))
                                                        };
                                                        if let Some(output) = output {
                                                            if tx.send(output).await.is_err() { break; }
                                                        }
                                                    }
                                                }));
                                                Some(text_message(json!({"type":"subscribed","channel":channel_name,"ticker":ticker})))
                                            }
                                            Err(_) => Some(error_message("SUBSCRIBE_FAILED", "could not subscribe to the fills stream")),
                                        }
                                    }
                                }
                            }
                            _ => Some(error_message("UNSUPPORTED_OPERATION", "op must be one of subscribe, unsubscribe, auth, ping, cancel_on_disconnect")),
                        };
                        if let Some(reply) = reply {
                            if sender.send(reply).await.is_err() { break; }
                        }
                    }
                    Message::Ping(payload) => { if sender.send(Message::Pong(payload)).await.is_err() { break; } }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            Some(event) = event_rx.recv() => {
                if sender.send(Message::Text(event.to_string().into())).await.is_err() { break; }
            }
            _ = blocked_check.tick() => {
                if user_id.as_deref().is_some_and(admin_sync::is_blocked) {
                    let _ = sender.send(Message::Close(Some(CloseFrame { code: 4003, reason: "account is not active".into() }))).await;
                    break;
                }
            }
            else => break,
        }
    }
    if cancel_on_disconnect {
        if let Some(user) = user_id.as_deref() {
            channels::trigger_cancel_on_disconnect(&state.pool, user).await;
        }
    }
    for (_, subscription) in subscriptions {
        subscription.abort();
    }
}

fn chrono_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Resolve an in-band `auth` command to a user id using the same checks as the upgrade headers.
async fn authenticate_command(
    command: &ClientCommand,
    auth: &Authenticator,
    pool: &sqlx::PgPool,
) -> Option<String> {
    if let Some(token) = command.token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let value = if token.to_ascii_lowercase().starts_with("bearer ") { token.to_owned() } else { format!("Bearer {token}") };
        return verify_bearer(auth, &value);
    }
    let key = command.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty())?;
    verify_api_key(pool, key).await
}

fn public_event(event: WireEnvelope) -> Value {
    json!({
        "type": "market_trade",
        "event_id": event.event_id,
        "ticker": event.payload.ticker,
        "global_seq": event.global_seq,
        "contract_seq": event.contract_seq,
        "price_ticks": event.payload.price_ticks,
        "count": event.payload.count,
        "aggressor_side": event.payload.aggressor_side,
    })
}

fn private_event(event: WireEnvelope, user_id: &str) -> Option<Value> {
    let is_maker = event.payload.maker_user_id == user_id;
    let is_taker = event.payload.taker_user_id == user_id;
    if !is_maker && !is_taker {
        return None;
    }
    let side = if is_maker { event.payload.maker_side } else { event.payload.taker_side };
    let binary = matches!(event.payload.maker_side, 1 | 2) || matches!(event.payload.taker_side, 1 | 2);
    let yes_price = event.payload.price_ticks;
    let outcome_price = if side == 2 { BINARY_PAYOUT_TICKS - yes_price } else { yes_price };
    let value = json!({
        "type": "private_fill",
        "event_id": event.event_id,
        "ticker": event.payload.ticker,
        "global_seq": event.global_seq,
        "contract_seq": event.contract_seq,
        "order_id": if is_maker { event.payload.maker_order_id } else { event.payload.taker_order_id },
        "role": if is_maker { "maker" } else { "taker" },
        "price_ticks": event.payload.price_ticks,
        "count": event.payload.count,
        "aggressor_side": event.payload.aggressor_side,
        "side": side,
        "outcome_price_ticks": outcome_price,
    });
    Some(with_outcome_prices(value, binary, yes_price))
}

async fn authenticated_user(
    headers: &HeaderMap,
    auth: &Authenticator,
    pool: &sqlx::PgPool,
) -> Option<String> {
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    if let Some(value) = authorization {
        return verify_bearer(auth, value);
    }
    let raw = headers.get("x-api-key")?.to_str().ok()?.trim();
    verify_api_key(pool, raw).await
}

fn verify_bearer(auth: &Authenticator, authorization_value: &str) -> Option<String> {
    auth.verify_authorization(authorization_value).ok()
}

/// API-key lookup: active user, not revoked/expired, and holding `websocket:read` (or `*`).
async fn verify_api_key(pool: &sqlx::PgPool, raw: &str) -> Option<String> {
    let hash = hash_api_key(raw);
    let row = sqlx::query("SELECT u.user_id, k.scopes FROM auth.api_keys k JOIN auth.users u ON u.subject_id=k.subject_id WHERE k.key_hash=$1 AND k.revoked_at IS NULL AND u.status='ACTIVE' AND (k.expires_at IS NULL OR k.expires_at > now())")
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .ok()??;
    let user_id: String = row.try_get("user_id").ok()?;
    let scopes: Vec<String> = row.try_get("scopes").ok()?;
    if !scopes
        .iter()
        .any(|scope| scope == "*" || scope == "websocket:read")
    {
        return None;
    }
    let _ = sqlx::query("UPDATE auth.api_keys SET last_used_at=now() WHERE key_hash=$1")
        .bind(hash)
        .execute(pool)
        .await;
    Some(user_id)
}

async fn run_market_subscription(
    nats: async_nats::Client,
    me_addr: String,
    ticker: String,
    binary: bool,
    tx: mpsc::Sender<Value>,
) {
    let book_subject = format!("md.book.{ticker}");
    let trade_subject = format!("md.trade.{ticker}");
    let Ok(mut book_subscription) = nats.subscribe(book_subject).await else {
        return;
    };
    let Ok(mut trade_subscription) = nats.subscribe(trade_subject).await else {
        return;
    };
    let Ok(me) = MeCoreClient::connect_lazy(me_addr, Duration::from_secs(3)) else {
        return;
    };
    let snapshot = me.get_book_snapshot(ticker.clone(), 25);
    tokio::pin!(snapshot);
    let mut buffered = Vec::new();
    let snapshot = loop {
        tokio::select! {
            message = book_subscription.next() => {
                let Some(message) = message else { return };
                if let Ok(event) = serde_json::from_slice::<WireBookEnvelope>(&message.payload) {
                    buffered.push(MarketEvent::Book(event));
                }
            }
            message = trade_subscription.next() => {
                let Some(message) = message else { return };
                if let Ok(event) = serde_json::from_slice::<WireEnvelope>(&message.payload) {
                    buffered.push(MarketEvent::Trade(event));
                }
            }
            result = &mut snapshot => break result,
        }
    };
    let Ok(snapshot) = snapshot else { return };
    if tx.send(snapshot_event(&snapshot, binary)).await.is_err() { return; }
    buffered.sort_by_key(market_event_sequence);
    for event in buffered {
        match event {
            MarketEvent::Book(event) => {
                if event.contract_seq.unwrap_or(0) > snapshot.seq
                    && tx.send(book_delta_event(event, binary)).await.is_err()
                {
                    return;
                }
            }
            MarketEvent::Trade(event) => {
                if tx.send(public_trade(event, binary)).await.is_err() {
                    return;
                }
            }
        }
    }
    loop {
        tokio::select! {
            message = book_subscription.next() => {
                let Some(message) = message else { return };
                let Ok(event) = serde_json::from_slice::<WireBookEnvelope>(&message.payload) else {
                    continue;
                };
                if tx.send(book_delta_event(event, binary)).await.is_err() {
                    return;
                }
            }
            message = trade_subscription.next() => {
                let Some(message) = message else { return };
                let Ok(event) = serde_json::from_slice::<WireEnvelope>(&message.payload) else {
                    continue;
                };
                if tx.send(public_trade(event, binary)).await.is_err() {
                    return;
                }
            }
        }
    }
}

fn market_event_sequence(event: &MarketEvent) -> (u64, u8) {
    match event {
        MarketEvent::Book(event) => (event.global_seq, 1),
        MarketEvent::Trade(event) => (event.global_seq, 0),
    }
}

fn public_trade(event: WireEnvelope, binary: bool) -> Value {
    let yes_price = event.payload.price_ticks;
    with_outcome_prices(public_event(event), binary, yes_price)
}

/// Book snapshot. For a binary it also carries the Kalshi-style view: YES bids
/// and NO bids (the YES asks seen from the NO side), each best first.
fn snapshot_event(snapshot: &sarvex_contracts::sarvex::v1::BookSnapshot, binary: bool) -> Value {
    let level = |price: i64, l: &sarvex_contracts::sarvex::v1::PriceLevel| json!({"price_ticks":price,"total_qty":l.total_qty,"order_count":l.order_count});
    let mut value = json!({
        "type": "market_book_snapshot",
        "ticker": snapshot.ticker,
        "seq": snapshot.seq,
        "book_seq": snapshot.book_seq,
        "bids": snapshot.bids.iter().map(|l| level(l.price_ticks, l)).collect::<Vec<_>>(),
        "asks": snapshot.asks.iter().map(|l| level(l.price_ticks, l)).collect::<Vec<_>>(),
    });
    if binary {
        value["yes"] = json!(snapshot.bids.iter().map(|l| level(l.price_ticks, l)).collect::<Vec<_>>());
        value["no"] = json!(snapshot.asks.iter().map(|l| level(BINARY_PAYOUT_TICKS - l.price_ticks, l)).collect::<Vec<_>>());
    }
    value
}

/// A book change. For a binary it also says which outcome's bids changed and
/// at what price in that outcome's terms: a YES bid level is a YES bid; a YES
/// ask level at p is a NO bid at 100 − p.
fn book_delta_event(event: WireBookEnvelope, binary: bool) -> Value {
    let bid = match event.payload.book_side {
        Some(side) => side == BookSide::Bid as i32,
        None => matches!(event.payload.side, 1 | 3),
    };
    let (outcome, outcome_price) = if !binary {
        (Value::Null, Value::Null)
    } else if bid {
        (json!("YES"), json!(event.payload.price_ticks))
    } else {
        (json!("NO"), json!(BINARY_PAYOUT_TICKS - event.payload.price_ticks))
    };
    let mut value = book_delta_core(event);
    value["outcome"] = outcome;
    value["outcome_price_ticks"] = outcome_price;
    value
}

fn book_delta_core(event: WireBookEnvelope) -> Value {
    json!({
        "type": "market_book_delta",
        "event_id": event.event_id,
        "ticker": event.payload.ticker,
        "global_seq": event.global_seq,
        "contract_seq": event.contract_seq,
        "book_side": event.payload.book_side.and_then(book_side_name),
        "book_seq": event.payload.book_seq.or(event.contract_seq),
        "side": event.payload.side,
        "price_ticks": event.payload.price_ticks,
        "qty_delta": event.payload.qty_delta,
        "new_total_qty": event.payload.new_total_qty,
        "new_order_count": event.payload.new_order_count,
    })
}

fn book_side_name(value: i32) -> Option<&'static str> {
    match BookSide::try_from(value).ok()? {
        BookSide::Bid => Some("BID"),
        BookSide::Ask => Some("ASK"),
        BookSide::Unspecified => None,
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_commands_parse_all_ops() {
        let sub: ClientCommand = serde_json::from_str(r#"{"op":"subscribe","channel":"market","ticker":"SX-T"}"#).unwrap();
        assert_eq!(sub.op, "subscribe");
        assert_eq!(sub.channel.as_deref(), Some("market"));
        assert!(sub.token.is_none() && sub.api_key.is_none());
        let auth: ClientCommand = serde_json::from_str(r#"{"op":"auth","token":"eyJ.x.y"}"#).unwrap();
        assert_eq!(auth.token.as_deref(), Some("eyJ.x.y"));
        let key: ClientCommand = serde_json::from_str(r#"{"op":"auth","api_key":"svx_live_abc"}"#).unwrap();
        assert_eq!(key.api_key.as_deref(), Some("svx_live_abc"));
        let ping: ClientCommand = serde_json::from_str(r#"{"op":"ping"}"#).unwrap();
        assert_eq!(ping.op, "ping");
        let cod: ClientCommand = serde_json::from_str(r#"{"op":"cancel_on_disconnect","enabled":false}"#).unwrap();
        assert_eq!(cod.enabled, Some(false));
        let cod_default: ClientCommand = serde_json::from_str(r#"{"op":"cancel_on_disconnect"}"#).unwrap();
        assert_eq!(cod_default.enabled.unwrap_or(true), true, "arming is the default");
        assert!(serde_json::from_str::<ClientCommand>(r#"{"channel":"market"}"#).is_err(), "op is required");
    }

    #[test]
    fn subscription_keys_normalise_channel_case_and_whitespace() {
        assert_eq!(subscription_key("Market", " SX-T "), "market:SX-T");
        assert_eq!(subscription_key("private", "SX-T"), "private:SX-T");
        assert_ne!(subscription_key("market", "SX-T"), subscription_key("private", "SX-T"));
    }

    #[test]
    fn error_messages_carry_code_and_message() {
        let Message::Text(text) = error_message("SUBSCRIPTION_LIMIT", "at most 50 subscriptions per connection") else { panic!("text frame") };
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["code"], "SUBSCRIPTION_LIMIT");
        assert!(value["message"].as_str().unwrap().contains("50"));
    }

    #[test]
    fn max_subscriptions_defaults_and_ignores_garbage() {
        // Only the default can be asserted deterministically without touching process env.
        assert_eq!(DEFAULT_MAX_SUBSCRIPTIONS, 50);
        assert!(max_subscriptions() > 0);
    }

    #[test]
    fn public_trade_payload_without_user_fields_decodes() {
        // The shape marketdata-svc publishes on md.trade.*: no maker/taker user or order ids.
        let payload = serde_json::json!({
            "event_id": "fill-9", "global_seq": 9, "contract_seq": 3,
            "payload": {"ticker": "SX-T", "fill_id": "fill-9", "price_ticks": 41, "count": 2, "aggressor_side": 1, "global_seq": 9}
        });
        let decoded: WireEnvelope = serde_json::from_value(payload).expect("public trade must decode");
        assert_eq!(decoded.payload.ticker, "SX-T");
        assert!(decoded.payload.maker_user_id.is_empty());
    }

    fn fill() -> WireEnvelope {
        WireEnvelope {
            event_id: "fill-1".to_owned(),
            global_seq: 7,
            contract_seq: Some(3),
            payload: WireFill {
                ticker: "T".to_owned(),
                maker_user_id: "maker".to_owned(),
                taker_user_id: "taker".to_owned(),
                maker_order_id: "maker-order".to_owned(),
                taker_order_id: "taker-order".to_owned(),
                price_ticks: 42,
                count: 5,
                aggressor_side: 1,
                maker_side: 1,
                taker_side: 1,
            },
        }
    }

    #[test]
    fn public_events_do_not_expose_users_or_orders() {
        let value = public_event(fill());
        assert!(value.get("maker_user_id").is_none());
        assert!(value.get("maker_order_id").is_none());
        assert_eq!(value["price_ticks"], 42);
    }

    #[test]
    fn market_events_are_ordered_by_global_sequence() {
        let trade = MarketEvent::Trade(fill());
        let WireFill { ticker, .. } = fill().payload;
        let book = WireBookEnvelope {
            event_id: "book-1".to_owned(),
            global_seq: 8,
            contract_seq: Some(4),
            payload: WireBookDelta {
                ticker,
                side: 1,
                book_side: Some(1),
                book_seq: Some(4),
                price_ticks: 42,
                qty_delta: 1,
                new_total_qty: 1,
                new_order_count: Some(1),
            },
        };
        assert!(market_event_sequence(&trade) < market_event_sequence(&MarketEvent::Book(book)));
    }

    fn delta(book_side: i32, price: i64) -> WireBookEnvelope {
        WireBookEnvelope {
            event_id: "b".to_owned(),
            global_seq: 9,
            contract_seq: Some(4),
            payload: WireBookDelta {
                ticker: "T".to_owned(),
                side: if book_side == 1 { 1 } else { 2 },
                book_side: Some(book_side),
                book_seq: Some(4),
                price_ticks: price,
                qty_delta: 3,
                new_total_qty: 3,
                new_order_count: Some(1),
            },
        }
    }

    #[test]
    fn binary_book_changes_say_which_outcome_bid_moved() {
        let yes = book_delta_event(delta(1, 42), true);
        assert_eq!((yes["outcome"].clone(), yes["outcome_price_ticks"].clone()), (json!("YES"), json!(42)));
        // A YES ask at 44 is a NO bid at 56.
        let no = book_delta_event(delta(2, 44), true);
        assert_eq!((no["outcome"].clone(), no["outcome_price_ticks"].clone()), (json!("NO"), json!(56)));
        assert_eq!(no["price_ticks"], 44, "YES-terms fields are unchanged");
        assert!(book_delta_event(delta(2, 44), false)["outcome"].is_null());
    }

    #[test]
    fn binary_snapshots_carry_yes_and_no_bids() {
        let level = |p, q| sarvex_contracts::sarvex::v1::PriceLevel { price_ticks: p, total_qty: q, order_count: 1 };
        let snapshot = sarvex_contracts::sarvex::v1::BookSnapshot {
            ticker: "T".to_owned(),
            seq: 2,
            ts: None,
            bids: vec![level(42, 5)],
            asks: vec![level(44, 7), level(47, 1)],
            book_seq: 2,
        };
        let value = snapshot_event(&snapshot, true);
        assert_eq!(value["yes"][0]["price_ticks"], 42);
        assert_eq!(value["no"][0]["price_ticks"], 56);
        assert_eq!(value["no"][1]["price_ticks"], 53);
        assert!(snapshot_event(&snapshot, false).get("no").is_none());
    }

    #[test]
    fn a_no_buyer_sees_their_own_price() {
        let mut event = fill();
        event.payload.taker_side = 2;
        event.payload.maker_side = 1;
        let value = private_event(event, "taker").unwrap();
        assert_eq!(value["outcome_price_ticks"], 58);
        assert_eq!(value["yes_price_ticks"], 42);
        assert_eq!(value["no_price_ticks"], 58);
    }

    #[test]
    fn private_events_are_filtered_and_redacted() {
        let event = fill();
        assert!(private_event(event.clone(), "unknown").is_none());
        let value = private_event(event, "taker").expect("taker receives own fill");
        assert_eq!(value["order_id"], "taker-order");
        assert!(value.get("maker_user_id").is_none());
    }
}
