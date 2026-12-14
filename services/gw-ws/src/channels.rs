//! WebSocket channels added in protocol `sarvaex-ws/1`:
//!
//! * `orders`    – the authenticated user's own order updates (accepted, filled, cancelled,
//!                 expired, rejected). Fed by Postgres NOTIFY `order_events`.
//! * `lifecycle` – contract state changes (opened, closed, settled…). NOTIFY `market_lifecycle`.
//! * `ticker`    – last price and rolling 24h statistics per market, on every trade.
//! * `candles`   – the live OHLCV candle for one market and interval.
//! * `announcements` – platform announcements and votes opening/closing (NOTIFY `announcements`),
//!   plus vote counts for signed-in subscribers (NOTIFY `poll_counts`, batched). Migration 000037.
//!
//! `orders` and `lifecycle` come from database triggers (migration 000023) so every writer is
//! covered, including orders expired by the sweeper and contracts closed by SQL. One
//! `PgListener` per gateway process fans events out over a broadcast channel.

use super::*;
use tokio::sync::broadcast;

pub(crate) const PG_ORDER_EVENTS: &str = "order_events";
pub(crate) const PG_NOTIFICATIONS: &str = "account_notifications";
pub(crate) const PG_MARKET_LIFECYCLE: &str = "market_lifecycle";
pub(crate) const PG_EXCHANGE_STATUS: &str = "exchange_status";
/// Platform announcements and poll openings/closings (migration 000037), public.
pub(crate) const PG_ANNOUNCEMENTS: &str = "announcements";
/// Vote counts after every vote; batched per poll before going to signed-in subscribers.
pub(crate) const PG_POLL_COUNTS: &str = "poll_counts";
/// At most one `poll_counts` message per poll per connection in this window.
const POLL_COUNTS_EVERY: Duration = Duration::from_secs(10);
/// How long in-memory 24h statistics are trusted before being re-read from the database.
const TICKER_REFRESH: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(crate) struct PgEvent {
    pub channel: String,
    pub payload: Value,
}

/// Listens on the two NOTIFY channels forever, reconnecting on failure.
pub(crate) async fn run_pg_listener(pool: sqlx::PgPool, tx: broadcast::Sender<PgEvent>) {
    loop {
        match sqlx::postgres::PgListener::connect_with(&pool).await {
            Ok(mut listener) => {
                if let Err(error) = listener.listen_all([PG_ORDER_EVENTS, PG_MARKET_LIFECYCLE, PG_EXCHANGE_STATUS, PG_NOTIFICATIONS, PG_ANNOUNCEMENTS, PG_POLL_COUNTS]).await {
                    tracing::warn!(%error, "gw-ws could not LISTEN; retrying");
                } else {
                    tracing::info!("gw-ws listening for order and lifecycle events");
                    loop {
                        match listener.recv().await {
                            Ok(notification) => {
                                if let Ok(payload) = serde_json::from_str::<Value>(notification.payload()) {
                                    // No receivers is normal (nobody subscribed); ignore the error.
                                    let _ = tx.send(PgEvent { channel: notification.channel().to_owned(), payload });
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "gw-ws event listener dropped; reconnecting");
                                break;
                            }
                        }
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "gw-ws could not open the event listener; retrying"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

pub(crate) fn is_extended_channel(channel: &str) -> bool {
    matches!(channel, "orders" | "ticker" | "candles" | "lifecycle" | "exchange" | "notifications" | "announcements")
}

/// Candle intervals and their length in seconds (same set as `GET /v1/markets/{t}/candles`).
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

/// Start of the bucket containing `epoch_seconds`.
pub(crate) fn bucket_start(epoch_seconds: i64, interval_seconds: i64) -> i64 {
    epoch_seconds.div_euclid(interval_seconds) * interval_seconds
}

fn iso(epoch_seconds: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(epoch_seconds, 0)
        .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// The frame sent on `orders`. The user id is never included.
pub(crate) fn order_update_frame(payload: &Value) -> Value {
    let int = |name: &str| payload.get(name).and_then(Value::as_i64).unwrap_or(0);
    let count = int("count");
    let remaining = (count - int("filled_count") - int("cancelled_count") - int("expired_count")).max(0);
    let mut frame = json!({
        "type": "order_update",
        "order_id": payload.get("order_id").cloned().unwrap_or(Value::Null),
        "client_order_id": payload.get("client_order_id").cloned().unwrap_or(Value::Null),
        "ticker": payload.get("ticker").cloned().unwrap_or(Value::Null),
        "status": payload.get("status").cloned().unwrap_or(Value::Null),
        "previous_status": payload.get("previous_status").cloned().unwrap_or(Value::Null),
        "price_ticks": int("price_ticks"),
        "count": count,
        "filled_count": int("filled_count"),
        "remaining_count": remaining,
        "cancelled_count": int("cancelled_count"),
        "expired_count": int("expired_count"),
        "avg_fill_price_ticks": int("avg_fill_price_ticks"),
        "reject_code": payload.get("reject_code").cloned().unwrap_or(Value::Null),
        "updated_at": payload.get("updated_at").cloned().unwrap_or(Value::Null),
    });
    // Trigger orders (status TRIGGER_*) also say what arms them and, once fired, which order they became.
    if let Some(trigger) = payload.get("trigger_price_ticks").filter(|v| !v.is_null()) {
        frame["trigger_price_ticks"] = trigger.clone();
        frame["fired_order_id"] = payload.get("fired_order_id").cloned().unwrap_or(Value::Null);
        frame["held_reason"] = payload.get("held_reason").cloned().unwrap_or(Value::Null);
    }
    frame
}

/// The frame sent on `notifications`. The user id is never included.
pub(crate) fn notification_frame(payload: &Value) -> Value {
    json!({
        "type": "notification",
        "notification_id": payload.get("notification_id").cloned().unwrap_or(Value::Null),
        "kind": payload.get("kind").cloned().unwrap_or(Value::Null),
        "title": payload.get("title").cloned().unwrap_or(Value::Null),
        "message": payload.get("message").cloned().unwrap_or(Value::Null),
        "data": payload.get("data").cloned().unwrap_or(Value::Null),
        "created_at": payload.get("created_at").cloned().unwrap_or(Value::Null),
    })
}

pub(crate) fn lifecycle_frame(payload: &Value) -> Value {
    json!({
        "type": "market_lifecycle",
        "ticker": payload.get("ticker").cloned().unwrap_or(Value::Null),
        "event_ticker": payload.get("event_ticker").cloned().unwrap_or(Value::Null),
        "old_state": payload.get("old_state").cloned().unwrap_or(Value::Null),
        "new_state": payload.get("new_state").cloned().unwrap_or(Value::Null),
        "close_at": payload.get("close_at").cloned().unwrap_or(Value::Null),
        "ts": payload.get("ts").cloned().unwrap_or(Value::Null),
    })
}

/// Whether a database event belongs on a subscription.
pub(crate) fn event_matches(event: &PgEvent, pg_channel: &str, ticker_filter: &str, user: Option<&str>) -> bool {
    if event.channel != pg_channel {
        return false;
    }
    if let Some(user) = user {
        if event.payload.get("user_id").and_then(Value::as_str) != Some(user) {
            return false;
        }
    }
    ticker_filter == "*" || event.payload.get("ticker").and_then(Value::as_str) == Some(ticker_filter)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Candle {
    pub bucket: i64,
    pub open: i64,
    pub high: i64,
    pub low: i64,
    pub close: i64,
    pub volume: i64,
    pub trades: i64,
}

impl Candle {
    pub(crate) fn start(bucket: i64, price: i64, count: i64) -> Self {
        Self { bucket, open: price, high: price, low: price, close: price, volume: count, trades: 1 }
    }
    pub(crate) fn apply(&mut self, price: i64, count: i64) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.volume += count;
        self.trades += 1;
    }
    pub(crate) fn frame(&self, ticker: &str, interval: &str, closed: bool) -> Value {
        json!({
            "type": "candle", "ticker": ticker, "interval": interval, "ts": iso(self.bucket),
            "open": self.open, "high": self.high, "low": self.low, "close": self.close,
            "volume": self.volume, "trades": self.trades, "closed": closed,
        })
    }
}

/// Applies one trade to the live candle. Returns the frames to send: the finished candle
/// (`closed: true`) when the trade opens a new bucket, then the current one.
pub(crate) fn roll_candle(current: &mut Option<Candle>, bucket: i64, price: i64, count: i64, ticker: &str, interval: &str) -> Vec<Value> {
    let mut frames = Vec::new();
    match current {
        Some(candle) if candle.bucket == bucket => candle.apply(price, count),
        Some(candle) => {
            frames.push(candle.frame(ticker, interval, true));
            *current = Some(Candle::start(bucket, price, count));
        }
        None => *current = Some(Candle::start(bucket, price, count)),
    }
    if let Some(candle) = current {
        frames.push(candle.frame(ticker, interval, false));
    }
    frames
}

#[derive(Debug, Clone, Default)]
struct TickerStats {
    last: Option<i64>,
    open_24h: Option<i64>,
    high_24h: Option<i64>,
    low_24h: Option<i64>,
    volume_24h: i64,
    trades_24h: i64,
    loaded: Option<std::time::Instant>,
}

impl TickerStats {
    fn apply(&mut self, price: i64, count: i64) {
        self.last = Some(price);
        self.open_24h.get_or_insert(price);
        self.high_24h = Some(self.high_24h.map_or(price, |value| value.max(price)));
        self.low_24h = Some(self.low_24h.map_or(price, |value| value.min(price)));
        self.volume_24h += count;
        self.trades_24h += 1;
    }
    fn frame(&self, ticker: &str, last_count: Option<i64>, global_seq: Option<u64>) -> Value {
        json!({
            "type": "ticker", "ticker": ticker,
            "last_price_ticks": self.last, "last_count": last_count,
            "price_change_24h_ticks": match (self.last, self.open_24h) { (Some(l), Some(o)) => Some(l - o), _ => None },
            "volume_24h": self.volume_24h, "trades_24h": self.trades_24h,
            "high_24h_ticks": self.high_24h, "low_24h_ticks": self.low_24h,
            "global_seq": global_seq,
            "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
    }
}

/// The exchange mode in force, as the frame sent on the `exchange` channel.
pub(crate) async fn exchange_status_frame(pool: &sqlx::PgPool) -> Option<Value> {
    let row = sqlx::query("SELECT effective_mode, mode, in_maintenance, message, maintenance_starts_at, maintenance_ends_at FROM orders.exchange_status_now")
        .fetch_optional(pool)
        .await
        .ok()??;
    let mode: String = row.try_get("effective_mode").ok()?;
    Some(json!({
        "type": "exchange_status",
        "mode": mode,
        "configured_mode": row.try_get::<String, _>("mode").ok()?,
        "trading_active": mode == "OPEN",
        "in_maintenance": row.try_get::<bool, _>("in_maintenance").ok()?,
        "message": row.try_get::<String, _>("message").ok()?,
        "maintenance_starts_at": row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("maintenance_starts_at").ok()?,
        "maintenance_ends_at": row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("maintenance_ends_at").ok()?,
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    }))
}

/// Cancel-on-disconnect: asks order-router to cancel the user's working orders now, by
/// writing an already-due row to the dead man's switch table it sweeps every second.
pub(crate) async fn trigger_cancel_on_disconnect(pool: &sqlx::PgPool, user_id: &str) {
    let result = sqlx::query(
        "INSERT INTO orders.cancel_after (user_id, fire_at, seconds, source) VALUES ($1, now(), 0, 'disconnect') \
         ON CONFLICT (user_id) DO UPDATE SET fire_at = now(), source = 'disconnect'",
    )
    .bind(user_id)
    .execute(pool)
    .await;
    match result {
        Ok(_) => tracing::warn!(%user_id, "connection dropped with cancel-on-disconnect set; cancelling orders"),
        Err(error) => tracing::error!(%user_id, %error, "cancel-on-disconnect could not be recorded"),
    }
}

async fn load_ticker_stats(pool: &sqlx::PgPool, ticker: &str) -> Option<TickerStats> {
    let row = sqlx::query(
        "SELECT (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS last_price, \
                (array_agg(price_ticks ORDER BY global_seq ASC) FILTER (WHERE created_at > now() - interval '24 hours'))[1] AS open_24h, \
                MAX(price_ticks) FILTER (WHERE created_at > now() - interval '24 hours') AS high_24h, \
                MIN(price_ticks) FILTER (WHERE created_at > now() - interval '24 hours') AS low_24h, \
                COALESCE(SUM(count) FILTER (WHERE created_at > now() - interval '24 hours'),0)::bigint AS volume_24h, \
                COUNT(*) FILTER (WHERE created_at > now() - interval '24 hours')::bigint AS trades_24h \
         FROM orders.fills WHERE ticker=$1",
    )
    .bind(ticker)
    .fetch_one(pool)
    .await
    .ok()?;
    Some(TickerStats {
        last: row.try_get("last_price").ok()?,
        open_24h: row.try_get("open_24h").ok()?,
        high_24h: row.try_get("high_24h").ok()?,
        low_24h: row.try_get("low_24h").ok()?,
        volume_24h: row.try_get("volume_24h").ok()?,
        trades_24h: row.try_get("trades_24h").ok()?,
        loaded: Some(std::time::Instant::now()),
    })
}

async fn load_current_candle(pool: &sqlx::PgPool, ticker: &str, bucket: i64, seconds: i64) -> Option<Candle> {
    let row = sqlx::query(
        "SELECT (array_agg(price_ticks ORDER BY global_seq ASC))[1] AS open, MAX(price_ticks) AS high, MIN(price_ticks) AS low, \
                (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS close, COALESCE(SUM(count),0)::bigint AS volume, COUNT(*)::bigint AS trades \
         FROM orders.fills WHERE ticker=$1 AND created_at >= to_timestamp($2) AND created_at < to_timestamp($3)",
    )
    .bind(ticker)
    .bind(bucket as f64)
    .bind((bucket + seconds) as f64)
    .fetch_one(pool)
    .await
    .ok()?;
    let trades: i64 = row.try_get("trades").ok()?;
    if trades == 0 {
        return None;
    }
    Some(Candle {
        bucket,
        open: row.try_get::<Option<i64>, _>("open").ok()??,
        high: row.try_get::<Option<i64>, _>("high").ok()??,
        low: row.try_get::<Option<i64>, _>("low").ok()??,
        close: row.try_get::<Option<i64>, _>("close").ok()??,
        volume: row.try_get("volume").ok()?,
        trades,
    })
}

async fn forward_pg_events(
    mut rx: broadcast::Receiver<PgEvent>,
    pg_channel: &'static str,
    ws_channel: &'static str,
    ticker_filter: String,
    user: Option<String>,
    tx: mpsc::Sender<Value>,
) {
    loop {
        match rx.recv().await {
            Ok(event) => {
                if !event_matches(&event, pg_channel, &ticker_filter, user.as_deref()) {
                    continue;
                }
                let frame = match pg_channel {
                    PG_ORDER_EVENTS => order_update_frame(&event.payload),
                    PG_MARKET_LIFECYCLE => lifecycle_frame(&event.payload),
                    PG_NOTIFICATIONS => notification_frame(&event.payload),
                    // The router already sends the exchange status as a ready frame.
                    _ => event.payload.clone(),
                };
                if tx.send(frame).await.is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                let notice = json!({"type": "error", "code": "EVENTS_DROPPED", "channel": ws_channel, "skipped": skipped,
                    "message": "this connection fell behind and missed events; reconcile over REST"});
                if tx.send(notice).await.is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// The announcement-channel message types gw-ws passes on; anything else on the NOTIFY channel is dropped.
const ANNOUNCEMENT_TYPES: &[&str] = &["announcement", "announcement_withdrawn", "poll_opened", "poll_closed"];

/// A NOTIFY payload from `announcements` as the frame subscribers get, or `None` for an unknown type.
pub(crate) fn announcement_frame(payload: &Value) -> Option<Value> {
    let kind = payload.get("type").and_then(Value::as_str)?;
    ANNOUNCEMENT_TYPES.contains(&kind).then(|| payload.clone())
}

/// A `poll_counts` NOTIFY payload as `(poll_id, frame)`.
pub(crate) fn poll_counts_frame(payload: &Value) -> Option<(i64, Value)> {
    let poll_id = payload.get("poll_id").and_then(Value::as_i64)?;
    let interested = payload.get("interested").and_then(Value::as_i64)?;
    let not_interested = payload.get("not_interested").and_then(Value::as_i64)?;
    Some((
        poll_id,
        json!({"type": "poll_counts", "poll_id": poll_id, "interested": interested, "not_interested": not_interested, "total": interested + not_interested}),
    ))
}

/// The `announcements` channel. Announcements and poll openings/closings go to everyone at once; vote
/// counts only to signed-in subscribers (logged-out visitors never see counts), at most one message per
/// poll every POLL_COUNTS_EVERY, carrying the latest numbers.
async fn run_announcements(mut rx: broadcast::Receiver<PgEvent>, signed_in: bool, tx: mpsc::Sender<Value>) {
    let mut pending: HashMap<i64, Value> = HashMap::new();
    let mut tick = tokio::time::interval(POLL_COUNTS_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            received = rx.recv() => match received {
                Ok(event) if event.channel == PG_ANNOUNCEMENTS => {
                    let Some(frame) = announcement_frame(&event.payload) else {
                        tracing::warn!("dropped an announcement event of an unknown type");
                        continue;
                    };
                    if tx.send(frame).await.is_err() {
                        break;
                    }
                }
                Ok(event) if event.channel == PG_POLL_COUNTS && signed_in => {
                    if let Some((poll_id, frame)) = poll_counts_frame(&event.payload) {
                        pending.insert(poll_id, frame);
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    let notice = json!({"type": "error", "code": "EVENTS_DROPPED", "channel": "announcements", "skipped": skipped,
                        "message": "this connection fell behind and missed events; reload announcements and polls over REST"});
                    if tx.send(notice).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tick.tick() => {
                for (_, frame) in pending.drain() {
                    if tx.send(frame).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_ticker(nats: async_nats::Client, pool: sqlx::PgPool, ticker: String, tx: mpsc::Sender<Value>) {
    let subject = if ticker == "*" { "md.trade.*".to_owned() } else { format!("md.trade.{ticker}") };
    let Ok(mut trades) = nats.subscribe(subject).await else { return };
    let mut stats: HashMap<String, TickerStats> = HashMap::new();
    if ticker != "*" {
        // A single-market subscription starts with the current picture.
        let initial = load_ticker_stats(&pool, &ticker).await.unwrap_or_default();
        if tx.send(initial.frame(&ticker, None, None)).await.is_err() {
            return;
        }
        stats.insert(ticker.clone(), initial);
    }
    while let Some(message) = trades.next().await {
        let Ok(event) = serde_json::from_slice::<WireEnvelope>(&message.payload) else { continue };
        let name = event.payload.ticker.clone();
        let entry = stats.entry(name.clone()).or_default();
        let stale = entry.loaded.is_none_or(|loaded| loaded.elapsed() > TICKER_REFRESH);
        if stale {
            // Re-read the 24h window (it rolls forward); the trade is usually already in it.
            match load_ticker_stats(&pool, &name).await {
                Some(fresh) => {
                    *entry = fresh;
                    if entry.last.is_none() {
                        entry.apply(event.payload.price_ticks, event.payload.count);
                    } else {
                        entry.last = Some(event.payload.price_ticks);
                    }
                }
                None => entry.apply(event.payload.price_ticks, event.payload.count),
            }
        } else {
            entry.apply(event.payload.price_ticks, event.payload.count);
        }
        if tx.send(entry.frame(&name, Some(event.payload.count), Some(event.global_seq))).await.is_err() {
            break;
        }
    }
}

async fn run_candles(nats: async_nats::Client, pool: sqlx::PgPool, ticker: String, interval: String, seconds: i64, tx: mpsc::Sender<Value>) {
    let Ok(mut trades) = nats.subscribe(format!("md.trade.{ticker}")).await else { return };
    let now_bucket = bucket_start(chrono::Utc::now().timestamp(), seconds);
    let mut current = load_current_candle(&pool, &ticker, now_bucket, seconds).await;
    if let Some(candle) = &current {
        if tx.send(candle.frame(&ticker, &interval, false)).await.is_err() {
            return;
        }
    }
    while let Some(message) = trades.next().await {
        let Ok(event) = serde_json::from_slice::<WireEnvelope>(&message.payload) else { continue };
        let bucket = bucket_start(chrono::Utc::now().timestamp(), seconds);
        for frame in roll_candle(&mut current, bucket, event.payload.price_ticks, event.payload.count, &ticker, &interval) {
            if tx.send(frame).await.is_err() {
                return;
            }
        }
    }
}

/// Handles `subscribe` / `unsubscribe` for the extended channels and returns the reply frame.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle(
    op: &str,
    channel: &str,
    command: &ClientCommand,
    state: &AppState,
    nats: &async_nats::Client,
    user_id: &Option<String>,
    subscriptions: &mut HashMap<String, JoinHandle<()>>,
    limit: usize,
    tx: &mpsc::Sender<Value>,
) -> Message {
    let requested = command.ticker.as_deref().map(str::trim).filter(|value| !value.is_empty());
    let ticker = match (channel, requested) {
        (_, Some(value)) => value.to_owned(),
        ("orders" | "lifecycle" | "ticker" | "exchange" | "notifications" | "announcements", None) => "*".to_owned(),
        _ => return error_message("TICKER_REQUIRED", "ticker is required for this channel"),
    };
    // The exchange channel is exchange-wide; a ticker makes no sense on it.
    let ticker = if matches!(channel, "exchange" | "notifications" | "announcements") { "*".to_owned() } else { ticker };
    if channel == "candles" && ticker == "*" {
        return error_message("TICKER_REQUIRED", "candles need one ticker");
    }
    let interval = command.interval.as_deref().map(str::trim).filter(|value| !value.is_empty()).unwrap_or("1m").to_owned();
    let seconds = interval_seconds(&interval);
    if channel == "candles" && seconds.is_none() {
        return error_message("INVALID_INTERVAL", "interval must be one of 1m, 5m, 15m, 1h, 4h, 1d");
    }
    let key = if channel == "candles" { format!("candles:{ticker}:{interval}") } else { subscription_key(channel, &ticker) };
    let mut ack = json!({"channel": channel, "ticker": ticker});
    if channel == "candles" {
        ack["interval"] = json!(interval);
    }

    if op == "unsubscribe" {
        return match subscriptions.remove(&key) {
            Some(handle) => {
                handle.abort();
                ack["type"] = json!("unsubscribed");
                text_message(ack)
            }
            None => error_message("NOT_SUBSCRIBED", "no active subscription for that channel and ticker"),
        };
    }
    if subscriptions.contains_key(&key) {
        ack["type"] = json!("subscribed");
        ack["already_subscribed"] = json!(true);
        return text_message(ack);
    }
    if subscriptions.len() >= limit {
        return error_message("SUBSCRIPTION_LIMIT", &format!("at most {limit} subscriptions per connection"));
    }
    if matches!(channel, "orders" | "notifications") && user_id.is_none() {
        return error_message("UNAUTHENTICATED", &format!("the {channel} channel needs authentication: send {{\"op\":\"auth\",\"token\":\"<jwt>\"}} (or api_key) first"));
    }

    let handle = match channel {
        "orders" => tokio::spawn(forward_pg_events(state.pg_events.subscribe(), PG_ORDER_EVENTS, "orders", ticker.clone(), user_id.clone(), tx.clone())),
        "lifecycle" => tokio::spawn(forward_pg_events(state.pg_events.subscribe(), PG_MARKET_LIFECYCLE, "lifecycle", ticker.clone(), None, tx.clone())),
        "notifications" => tokio::spawn(forward_pg_events(state.pg_events.subscribe(), PG_NOTIFICATIONS, "notifications", "*".to_owned(), user_id.clone(), tx.clone())),
        "announcements" => tokio::spawn(run_announcements(state.pg_events.subscribe(), user_id.is_some(), tx.clone())),
        "exchange" => {
            // Subscribe first, then send the mode in force, so no change can slip between.
            let events = state.pg_events.subscribe();
            if let Some(frame) = exchange_status_frame(&state.pool).await {
                let _ = tx.send(frame).await;
            }
            tokio::spawn(forward_pg_events(events, PG_EXCHANGE_STATUS, "exchange", "*".to_owned(), None, tx.clone()))
        }
        "ticker" => tokio::spawn(run_ticker(nats.clone(), state.pool.clone(), ticker.clone(), tx.clone())),
        _ => tokio::spawn(run_candles(nats.clone(), state.pool.clone(), ticker.clone(), interval.clone(), seconds.unwrap_or(60), tx.clone())),
    };
    subscriptions.insert(key, handle);
    ack["type"] = json!("subscribed");
    text_message(ack)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg(channel: &str, payload: Value) -> PgEvent {
        PgEvent { channel: channel.to_owned(), payload }
    }

    #[test]
    fn order_events_only_reach_their_owner() {
        let event = pg(PG_ORDER_EVENTS, json!({"user_id": "alice", "ticker": "SX-A", "order_id": "ord_1"}));
        assert!(event_matches(&event, PG_ORDER_EVENTS, "*", Some("alice")));
        assert!(event_matches(&event, PG_ORDER_EVENTS, "SX-A", Some("alice")));
        assert!(!event_matches(&event, PG_ORDER_EVENTS, "*", Some("bob")), "another user's order is never delivered");
        assert!(!event_matches(&event, PG_ORDER_EVENTS, "SX-B", Some("alice")));
        assert!(!event_matches(&event, PG_MARKET_LIFECYCLE, "*", None), "channels do not cross");
    }

    #[test]
    fn order_update_frame_hides_user_and_computes_remaining() {
        let frame = order_update_frame(&json!({
            "order_id": "ord_1", "client_order_id": "c1", "user_id": "alice", "ticker": "SX-A", "status": "PARTIAL",
            "previous_status": "OPEN", "price_ticks": 51, "count": 10, "filled_count": 4, "cancelled_count": 0,
            "expired_count": 0, "avg_fill_price_ticks": 51, "reject_code": "", "updated_at": "2026-11-10T00:00:00.000Z"
        }));
        assert_eq!(frame["type"], "order_update");
        assert_eq!(frame["remaining_count"], 6);
        assert_eq!(frame["status"], "PARTIAL");
        assert!(frame.get("user_id").is_none());
        let expired = order_update_frame(&json!({"count": 10, "filled_count": 4, "expired_count": 6, "status": "EXPIRED"}));
        assert_eq!(expired["remaining_count"], 0);
    }

    #[test]
    fn lifecycle_frame_and_filter() {
        let event = pg(PG_MARKET_LIFECYCLE, json!({"ticker": "SX-A", "event_ticker": "XEV-1", "old_state": "OPEN", "new_state": "CLOSED", "ts": "t"}));
        assert!(event_matches(&event, PG_MARKET_LIFECYCLE, "*", None));
        assert!(!event_matches(&event, PG_MARKET_LIFECYCLE, "SX-B", None));
        let frame = lifecycle_frame(&event.payload);
        assert_eq!(frame["type"], "market_lifecycle");
        assert_eq!(frame["new_state"], "CLOSED");
    }

    #[test]
    fn exchange_events_reach_every_subscriber() {
        let event = pg(PG_EXCHANGE_STATUS, json!({"type": "exchange_status", "mode": "CANCEL_ONLY", "trading_active": false}));
        assert!(event_matches(&event, PG_EXCHANGE_STATUS, "*", None));
        assert!(!event_matches(&event, PG_ORDER_EVENTS, "*", None));
        assert!(is_extended_channel("exchange"));
    }

    #[test]
    fn buckets_and_intervals() {
        assert_eq!(interval_seconds("1m"), Some(60));
        assert_eq!(interval_seconds("1d"), Some(86_400));
        assert_eq!(interval_seconds("3m"), None);
        assert_eq!(bucket_start(125, 60), 120);
        assert_eq!(bucket_start(120, 60), 120);
        assert_eq!(bucket_start(3_599, 3_600), 0);
        assert!(is_extended_channel("candles") && !is_extended_channel("market"));
    }

    #[test]
    fn candle_rolls_over_and_closes_the_previous_bucket() {
        let mut current = None;
        let first = roll_candle(&mut current, 120, 51, 10, "SX-A", "1m");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["open"], 51);
        assert_eq!(first[0]["closed"], false);
        let second = roll_candle(&mut current, 120, 53, 5, "SX-A", "1m");
        assert_eq!(second[0]["high"], 53);
        assert_eq!(second[0]["close"], 53);
        assert_eq!(second[0]["volume"], 15);
        assert_eq!(second[0]["trades"], 2);
        let third = roll_candle(&mut current, 180, 50, 1, "SX-A", "1m");
        assert_eq!(third.len(), 2, "finished candle then the new one");
        assert_eq!(third[0]["closed"], true);
        assert_eq!(third[0]["close"], 53);
        assert_eq!(third[1]["open"], 50);
        assert_eq!(third[1]["ts"], "1970-01-01T00:03:00Z");
    }

    #[test]
    fn ticker_stats_accumulate() {
        let mut stats = TickerStats::default();
        stats.apply(51, 10);
        stats.apply(55, 2);
        stats.apply(49, 1);
        let frame = stats.frame("SX-A", Some(1), Some(7));
        assert_eq!(frame["last_price_ticks"], 49);
        assert_eq!(frame["price_change_24h_ticks"], -2);
        assert_eq!(frame["high_24h_ticks"], 55);
        assert_eq!(frame["low_24h_ticks"], 49);
        assert_eq!(frame["volume_24h"], 13);
        assert_eq!(frame["trades_24h"], 3);
    }

    #[test]
    fn trigger_order_updates_carry_the_trigger_price_and_fired_order() {
        let payload = json!({
            "order_id": "trg_1", "client_order_id": "c", "user_id": "u", "ticker": "SXF-A", "status": "TRIGGER_FIRED",
            "previous_status": "TRIGGER_FIRING", "price_ticks": 0, "count": 3, "filled_count": 0, "cancelled_count": 0,
            "expired_count": 0, "avg_fill_price_ticks": 0, "reject_code": "", "trigger_price_ticks": 420,
            "fired_order_id": "ord_9", "updated_at": "2026-11-12T20:10:00.000Z"
        });
        let frame = order_update_frame(&payload);
        assert_eq!(frame["status"], "TRIGGER_FIRED");
        assert_eq!(frame["trigger_price_ticks"], 420);
        assert_eq!(frame["fired_order_id"], "ord_9");
        assert!(frame["held_reason"].is_null());
        let held = order_update_frame(&json!({"order_id": "trg_2", "status": "TRIGGER_PENDING", "previous_status": "TRIGGER_FIRING",
            "count": 1, "trigger_price_ticks": 420, "held_reason": "EXCHANGE_CANCEL_ONLY"}));
        assert_eq!(held["held_reason"], "EXCHANGE_CANCEL_ONLY", "a held trigger says why it is waiting");
        assert!(frame.get("user_id").is_none(), "the user id never leaves the gateway");
        // Ordinary orders keep their exact shape.
        let plain = order_update_frame(&json!({"order_id": "ord_1", "status": "OPEN", "count": 1}));
        assert!(plain.get("trigger_price_ticks").is_none());
    }

    #[test]
    fn notifications_only_reach_their_owner_and_hide_the_user_id() {
        let payload = json!({"notification_id": 7, "user_id": "alice", "kind": "TRIGGER_FIRED", "title": "Stop fired",
            "message": "m", "data": {"order_id": "ord_1"}, "created_at": "2026-11-12T20:00:00.000Z"});
        let event = PgEvent { channel: PG_NOTIFICATIONS.to_owned(), payload: payload.clone() };
        assert!(event_matches(&event, PG_NOTIFICATIONS, "*", Some("alice")));
        assert!(!event_matches(&event, PG_NOTIFICATIONS, "*", Some("bob")), "another user's notification is never delivered");
        let frame = notification_frame(&payload);
        assert_eq!(frame["type"], "notification");
        assert_eq!(frame["kind"], "TRIGGER_FIRED");
        assert_eq!(frame["notification_id"], 7);
        assert_eq!(frame["data"]["order_id"], "ord_1");
        assert!(frame.get("user_id").is_none());
        assert!(is_extended_channel("notifications"));
    }

    #[test]
    fn announcement_frames_pass_known_types_only() {
        let frame = announcement_frame(&json!({"type": "announcement", "announcement_id": 7, "title": "Hi"})).unwrap();
        assert_eq!(frame["announcement_id"], 7);
        assert!(announcement_frame(&json!({"type": "poll_closed", "poll_id": 3})).is_some());
        assert!(announcement_frame(&json!({"type": "order_update"})).is_none());
        assert!(announcement_frame(&json!({"poll_id": 3})).is_none());
        assert!(is_extended_channel("announcements"));
    }

    #[test]
    fn poll_counts_carry_a_total() {
        let (id, frame) = poll_counts_frame(&json!({"poll_id": 4, "interested": 12, "not_interested": 3})).unwrap();
        assert_eq!(id, 4);
        assert_eq!(frame, json!({"type": "poll_counts", "poll_id": 4, "interested": 12, "not_interested": 3, "total": 15}));
        assert!(poll_counts_frame(&json!({"poll_id": 4})).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn counts_reach_signed_in_subscribers_batched_and_never_logged_out_ones() {
        let (events, _) = broadcast::channel(64);
        let (signed_tx, mut signed_rx) = mpsc::channel(64);
        let (anon_tx, mut anon_rx) = mpsc::channel(64);
        tokio::spawn(run_announcements(events.subscribe(), true, signed_tx));
        tokio::spawn(run_announcements(events.subscribe(), false, anon_tx));
        tokio::task::yield_now().await;
        // The interval's first tick fires at once; let it pass before sending anything.
        tokio::time::sleep(Duration::from_millis(1)).await;
        for n in 1..=5 {
            events.send(PgEvent { channel: PG_POLL_COUNTS.into(), payload: json!({"poll_id": 9, "interested": n, "not_interested": 0}) }).unwrap();
        }
        events.send(PgEvent { channel: PG_ANNOUNCEMENTS.into(), payload: json!({"type": "announcement", "announcement_id": 1}) }).unwrap();
        tokio::task::yield_now().await;
        // Announcements go out straight away to both.
        assert_eq!(signed_rx.recv().await.unwrap()["type"], "announcement");
        assert_eq!(anon_rx.recv().await.unwrap()["type"], "announcement");
        // Five votes become one message with the latest count after the window.
        tokio::time::sleep(POLL_COUNTS_EVERY + Duration::from_millis(5)).await;
        let counts = signed_rx.recv().await.unwrap();
        assert_eq!((counts["type"].as_str(), counts["interested"].as_i64()), (Some("poll_counts"), Some(5)));
        assert!(signed_rx.try_recv().is_err(), "one message per poll per window");
        assert!(anon_rx.try_recv().is_err(), "logged-out subscribers never get counts");
    }
}
