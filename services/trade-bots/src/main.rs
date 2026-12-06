use anyhow::{Context, Result};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::{
    env,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MIN_BOTS: usize = 20;
const MAX_BOTS: usize = 50;
const MIN_BOOK_LEVELS: usize = 8;
const MAX_BOOK_LEVELS: usize = 12;
const DEFAULT_BOOK_LEVELS: usize = 10;
const DEFAULT_MARKET_BATCH_SIZE: usize = 8;

#[derive(Clone, Debug)]
struct Config {
    rest_url: String,
    bot_count: usize,
    funding_usdc: i64,
    book_levels: usize,
    interval: Duration,
    rounds: u64,
    tickers: Vec<String>,
    run_id: String,
    market_batch_size: usize,
    topup_below_usdc: i64,
    topup_every_rounds: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct MarketList {
    #[serde(default)]
    contracts: Vec<Market>,
}

#[derive(Debug, Deserialize)]
struct OrderBook {
    #[serde(default)]
    bids: Vec<BookLevel>,
    #[serde(default)]
    asks: Vec<BookLevel>,
}

#[derive(Debug, Deserialize)]
struct BookLevel {
    #[allow(dead_code)]
    price_ticks: i64,
    #[allow(dead_code)]
    total_qty: i64,
}

#[derive(Clone, Debug, Deserialize)]
struct Market {
    ticker: String,
    #[serde(default)]
    kind: i32,
    #[serde(default)]
    tick_size: i64,
    #[serde(default)]
    min_price_ticks: i64,
    #[serde(default)]
    max_price_ticks: i64,
    #[serde(default)]
    max_order_size: i64,
    #[serde(default)]
    position_limit_per_user: i64,
    #[serde(default)]
    close_at: Option<String>,
    #[serde(default)]
    expected_resolution_at: Option<String>,
}

impl Market {
    /// True once the market's close time (or, without one, its expected resolution time) has
    /// passed: such a contract is waiting to be settled and must not be quoted or traded.
    fn is_expired(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        let parse = |value: &Option<String>| {
            value
                .as_deref()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.with_timezone(&chrono::Utc))
        };
        parse(&self.close_at)
            .or_else(|| parse(&self.expected_resolution_at))
            .is_some_and(|deadline| deadline <= now)
    }
}

#[derive(Clone, Debug, Deserialize)]
struct LoginResponse {
    token: String,
}

#[derive(Clone, Debug)]
struct Bot {
    user_id: String,
    token: String,
}

#[derive(Debug, Serialize)]
struct DepositRequest {
    amount_usdc: i64,
    note: String,
}

#[derive(Debug, Serialize)]
struct OrderRequest {
    client_order_id: String,
    ticker: String,
    side: &'static str,
    action: &'static str,
    price_ticks: i64,
    count: i64,
    tif: &'static str,
    post_only: bool,
    reduce_only: bool,
    stp: &'static str,
}

#[derive(Debug, Default)]
struct OrderOutcome {
    accepted: bool,
    fill_count: usize,
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    sarvex_runtime::init_tracing("trade-bots");
    tracing::info!(
        bot_count = config.bot_count,
        funding_usdc = config.funding_usdc,
        book_levels = config.book_levels,
        rounds = config.rounds,
        interval_ms = config.interval.as_millis(),
        run_id = %config.run_id,
        market_batch_size = config.market_batch_size,
        "trade bot service starting"
    );

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
        .context("failed to build trade-bot HTTP client")?;
    let worker_config = config.clone();
    tokio::spawn(async move {
        if let Err(error) = run_worker(client, worker_config).await {
            tracing::error!(error = %error, "trade bot worker stopped");
        }
    });

    sarvex_runtime::run_health_service("trade-bots").await
}

impl Config {
    fn from_env() -> Result<Self> {
        let bot_count = env::var("BOT_COUNT")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(30)
            .clamp(MIN_BOTS, MAX_BOTS);
        let funding_usdc = env::var("BOT_FUND_USDC")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100_000)
            .max(1);
        let interval_ms = env::var("BOT_INTERVAL_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(30_000)
            .max(100);
        let rounds = env::var("BOT_ROUNDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        let book_levels = env::var("BOT_BOOK_LEVELS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(DEFAULT_BOOK_LEVELS);
        let rest_url = env::var("GW_REST_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:18080".to_owned())
            .trim_end_matches('/')
            .to_owned();
        let tickers = env::var("BOT_TICKERS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|ticker| !ticker.is_empty())
            .map(str::to_owned)
            .collect();
        let run_id = env::var("BOT_RUN_ID").unwrap_or_else(|_| {
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            format!("{millis}-{}", std::process::id())
        });
        let market_batch_size = env::var("BOT_MARKETS_PER_ROUND")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MARKET_BATCH_SIZE)
            .clamp(1, 16);
        // A bot whose spendable cash falls below this is credited `funding_usdc` again.
        // Makers absorb every taker fill, so without this they drain and the book empties.
        let topup_below_usdc = env::var("BOT_TOPUP_BELOW_USDC")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(funding_usdc / 5)
            .max(0);
        let topup_every_rounds = env::var("BOT_TOPUP_EVERY_ROUNDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(10);
        Ok(Self {
            rest_url,
            bot_count,
            funding_usdc,
            topup_below_usdc,
            topup_every_rounds,
            book_levels: bounded_book_levels(book_levels),
            interval: Duration::from_millis(interval_ms),
            rounds,
            tickers,
            run_id,
            market_batch_size,
        })
    }
}

async fn run_worker(client: Client, config: Config) -> Result<()> {
    let bots = loop {
        match provision_bots(&client, &config).await {
            Ok(bots) => break bots,
            Err(error) => {
                tracing::warn!(error = %error, "gateway not ready for bot provisioning; retrying");
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    };
    let mut round = 0_u64;
    let mut markets = Vec::new();

    loop {
        if markets.is_empty() {
            match load_markets(&client, &config).await {
                Ok(value) => markets = value,
                Err(error) => {
                    tracing::warn!(error = %error, "market catalog unavailable; retrying");
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
            }
            if markets.is_empty() {
                tracing::warn!("no open markets available; retrying");
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            tracing::info!(
                markets = markets.len(),
                "trade bots discovered open markets"
            );
        }

        round = round.saturating_add(1);
        if config.topup_every_rounds > 0 && (round == 1 || round.is_multiple_of(config.topup_every_rounds)) {
            top_up_bots(&client, &config, &bots, round).await;
        }
        for bot in &bots {
            if let Err(error) = cancel_working_orders(&client, &config.rest_url, bot).await {
                tracing::warn!(user = %bot.user_id, error = %error, "working-order refresh failed");
            }
        }
        let seeded_market_count = markets.len().min(round as usize * config.market_batch_size);
        let quotes = seed_books(
            &client,
            &config.rest_url,
            &bots,
            &markets[..seeded_market_count],
            round,
            config.book_levels,
            &config.run_id,
        )
        .await;
        let active_markets = &markets[..seeded_market_count];
        let mut submissions = 0_usize;
        let mut fills = 0_usize;
        for (market_index, market) in active_markets.iter().enumerate() {
            let (submitted, matched) = run_market_round(
                &client,
                &config.rest_url,
                &bots,
                market,
                round,
                market_index,
                &config.run_id,
            )
            .await;
            submissions += submitted;
            fills += matched;
        }
        tracing::info!(
            round,
            submissions,
            fills,
            quotes,
            markets = active_markets.len(),
            "trade bot round complete"
        );

        if config.rounds > 0 && round >= config.rounds {
            break;
        }
        tokio::time::sleep(config.interval).await;

        // A contract can close while the bot process remains alive. Refreshing
        // the catalog keeps the simulator from repeatedly submitting stale orders.
        if round.is_multiple_of(30) {
            match load_markets(&client, &config).await {
                Ok(value) => markets = value,
                Err(error) => tracing::warn!(error = %error, "market catalog refresh failed"),
            }
        }
    }
    Ok(())
}

async fn provision_bots(client: &Client, config: &Config) -> Result<Vec<Bot>> {
    let mut bots = Vec::with_capacity(config.bot_count);
    for index in 1..=config.bot_count {
        let user_id = format!("u_bot_{index:03}");
        let token: LoginResponse = post_json(
            client,
            &format!("{}/v1/auth/login", config.rest_url),
            None,
            None,
            serde_json::json!({"user_id": user_id}),
        )
        .await
        .with_context(|| format!("login failed for {user_id}"))?;
        if token.token.is_empty() {
            anyhow::bail!("login returned an empty token for {user_id}");
        }
        let funding_key = format!("trade-bot-funding-v1:{user_id}");
        let _: serde_json::Value = post_json(
            client,
            &format!("{}/v1/demo/deposits/credit", config.rest_url),
            Some(&token.token),
            Some(&funding_key),
            serde_json::json!(DepositRequest {
                amount_usdc: config.funding_usdc,
                note: "Sarvex deterministic trade bot funding".to_owned(),
            }),
        )
        .await
        .with_context(|| format!("funding failed for {user_id}"))?;
        let bot = Bot {
            user_id,
            token: token.token,
        };
        cancel_working_orders(client, &config.rest_url, &bot)
            .await
            .with_context(|| format!("working-order cleanup failed for {}", bot.user_id))?;
        bots.push(bot);
    }
    tracing::info!(bots = bots.len(), "trade bots provisioned and funded");
    Ok(bots)
}

/// Credits any bot that is nearly out of cash. The idempotency key includes the
/// round, so a retry in the same round cannot credit twice.
async fn top_up_bots(client: &Client, config: &Config, bots: &[Bot], round: u64) {
    let mut credited = 0_usize;
    for bot in bots {
        let cash = match client
            .get(format!("{}/v1/account/balance", config.rest_url))
            .bearer_auth(&bot.token)
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => match response.json::<serde_json::Value>().await {
                Ok(body) => cash_micro_usdc(&body),
                Err(_) => None,
            },
            _ => None,
        };
        let Some(cash) = cash else { continue };
        if !needs_top_up(cash, config.topup_below_usdc) {
            continue;
        }
        let key = format!("trade-bot-topup:{}:{}:{round}", config.run_id, bot.user_id);
        match post_json::<serde_json::Value>(
            client,
            &format!("{}/v1/demo/deposits/credit", config.rest_url),
            Some(&bot.token),
            Some(&key),
            serde_json::json!(DepositRequest {
                amount_usdc: config.funding_usdc,
                note: "Sarvex trade bot top-up".to_owned(),
            }),
        )
        .await
        {
            Ok(_) => credited += 1,
            Err(error) => tracing::warn!(user = %bot.user_id, error = %error, "bot top-up failed"),
        }
    }
    if credited > 0 {
        tracing::info!(round, credited, "trade bots topped up");
    }
}

/// `cash_micro_usdc` may arrive as a number or a string.
fn cash_micro_usdc(body: &serde_json::Value) -> Option<i64> {
    let value = body.get("cash_micro_usdc")?;
    value.as_i64().or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn needs_top_up(cash_micro_usdc: i64, below_usdc: i64) -> bool {
    cash_micro_usdc < below_usdc.saturating_mul(1_000_000)
}

async fn cancel_working_orders(client: &Client, rest_url: &str, bot: &Bot) -> Result<()> {
    for status in ["OPEN", "PARTIAL"] {
        let mut cursor = String::new();
        loop {
            let mut request = client
                .get(format!("{rest_url}/v1/orders"))
                .bearer_auth(&bot.token)
                .query(&[("status", status), ("limit", "500")]);
            if !cursor.is_empty() {
                request = request.query(&[("cursor", cursor.as_str())]);
            }
            let response = request
                .send()
                .await
                .context("working-order listing request failed")?
                .error_for_status()
                .context("working-order listing returned an error")?
                .json::<serde_json::Value>()
                .await
                .context("invalid working-order listing response")?;
            let orders = response
                .get("orders")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            for order in orders {
                let Some(order_id) = order.get("order_id").and_then(serde_json::Value::as_str)
                else {
                    continue;
                };
                let key = format!("bot-refresh-v1:{order_id}");
                let _: serde_json::Value = post_json(
                    client,
                    &format!("{rest_url}/v1/orders/{order_id}/cancel"),
                    Some(&bot.token),
                    Some(&key),
                    serde_json::json!({}),
                )
                .await
                .with_context(|| format!("working-order cancellation failed for {order_id}"))?;
            }
            cursor = response
                .get("next_cursor")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if cursor.is_empty() {
                break;
            }
        }
    }
    Ok(())
}

async fn load_markets(client: &Client, config: &Config) -> Result<Vec<Market>> {
    let response: MarketList = client
        .get(format!(
            "{}/v1/markets?state=OPEN&limit=500",
            config.rest_url
        ))
        .send()
        .await
        .context("market listing request failed")?
        .error_for_status()
        .context("market listing returned an error")?
        .json()
        .await
        .context("invalid market listing response")?;
    let mut markets: Vec<Market> = response
        .contracts
        .into_iter()
        .filter(|market| {
            !market.ticker.is_empty() && market.max_price_ticks > market.min_price_ticks
        })
        .filter(|market| !market.is_expired(chrono::Utc::now()))
        .filter(|market| {
            config.tickers.is_empty()
                || config.tickers.iter().any(|ticker| ticker == &market.ticker)
        })
        .collect();
    markets.sort_by(|left, right| left.ticker.cmp(&right.ticker));
    Ok(markets)
}

async fn seed_books(
    client: &Client,
    rest_url: &str,
    bots: &[Bot],
    markets: &[Market],
    round: u64,
    book_levels: usize,
    run_id: &str,
) -> usize {
    let maker_count = bots.len() / 3;
    if maker_count == 0 {
        tracing::warn!("trade bot book seeding skipped because no maker bots are available");
        return 0;
    }
    let levels = bounded_book_levels(book_levels);
    let mut accepted = 0_usize;
    for (market_index, market) in markets.iter().enumerate() {
        let book = load_order_book(client, rest_url, &market.ticker).await;
        let (bid_levels, ask_levels) = book
            .as_ref()
            .map_or((0, 0), |book| (book.bids.len(), book.asks.len()));
        // Refill to the configured target, not merely the minimum. The
        // synthetic taker can consume one level later in this round, so the
        // buffer prevents normal activity from dropping a side below eight.
        let need_bid = bid_levels < levels;
        let need_ask = ask_levels < levels;
        if !need_bid && !need_ask {
            continue;
        }
        let fair = fair_price(market, round, market_index);
        let step = price_step(market);
        for level in 1..=levels {
            let distance = step.saturating_mul(level as i64);
            let bid = passive_bid_price(
                market,
                align_price(market, fair.saturating_sub(distance)),
                book.as_ref().and_then(|book| book.asks.first()),
                level as i64,
            );
            let ask = passive_ask_price(
                market,
                align_price(market, fair.saturating_add(distance)),
                book.as_ref().and_then(|book| book.bids.first()),
                level as i64,
            );
            let count = quote_count(market, round + level as u64);
            let bid_bot = &bots[maker_slot(level, round, market_index, maker_count)];
            let ask_bot = &bots[maker_count + maker_slot(level, round, market_index, maker_count)];
            if need_bid {
                let Some(bid) = bid else { continue };
                let bid_outcome = submit_order(
                    client,
                    rest_url,
                    bid_bot,
                    market,
                    round,
                    level as u64,
                    "BUY",
                    bid,
                    count,
                    "GTC",
                    run_id,
                )
                .await;
                accepted += usize::from(bid_outcome.accepted);
            }
            if need_ask {
                let Some(ask) = ask else { continue };
                let ask_outcome = submit_order(
                    client,
                    rest_url,
                    ask_bot,
                    market,
                    round,
                    level as u64,
                    "SELL",
                    ask,
                    count,
                    "GTC",
                    run_id,
                )
                .await;
                accepted += usize::from(ask_outcome.accepted);
            }
        }
    }
    accepted
}

async fn load_order_book(client: &Client, rest_url: &str, ticker: &str) -> Option<OrderBook> {
    let url = format!("{rest_url}/v1/markets/{ticker}/orderbook?depth=12");
    let response = match client.get(&url).send().await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(ticker, error = %error, "order book request failed");
            return None;
        }
    };
    let status = response.status();
    let body = match response.text().await {
        Ok(body) => body,
        Err(error) => {
            tracing::warn!(ticker, error = %error, "order book response could not be read");
            return None;
        }
    };
    if !status.is_success() {
        tracing::warn!(ticker, %status, "order book request returned an error");
        return None;
    }
    match serde_json::from_str(&body) {
        Ok(book) => Some(book),
        Err(error) => {
            tracing::warn!(ticker, error = %error, "order book response could not be decoded");
            None
        }
    }
}

fn passive_bid_price(
    market: &Market,
    candidate: i64,
    best_ask: Option<&BookLevel>,
    level: i64,
) -> Option<i64> {
    let ceiling = best_ask
        .map(|best| {
            best.price_ticks
                .saturating_sub(price_step(market).saturating_mul(level))
        })
        .unwrap_or(market.max_price_ticks);
    (ceiling >= market.min_price_ticks).then(|| align_price(market, candidate.min(ceiling)))
}

fn passive_ask_price(
    market: &Market,
    candidate: i64,
    best_bid: Option<&BookLevel>,
    level: i64,
) -> Option<i64> {
    let floor = best_bid
        .map(|best| {
            best.price_ticks
                .saturating_add(price_step(market).saturating_mul(level))
        })
        .unwrap_or(market.min_price_ticks);
    (floor <= market.max_price_ticks).then(|| align_price(market, candidate.max(floor)))
}

async fn run_market_round(
    client: &Client,
    rest_url: &str,
    bots: &[Bot],
    market: &Market,
    round: u64,
    market_index: usize,
    run_id: &str,
) -> (usize, usize) {
    let maker_count = bots.len() / 3;
    let taker_start = maker_count * 2;
    let taker_count = bots.len() - taker_start;
    let fair = fair_price(market, round, market_index);
    let step = price_step(market);
    // Cross only the nearest passive level. A wide IOC would sweep every
    // quote in the eight-level demo book and make one side look empty.
    let taker_distance = step.saturating_mul(2);
    let buy_price = align_price(market, fair.saturating_add(taker_distance));
    let sell_price = align_price(market, fair.saturating_sub(taker_distance));
    // Keep each synthetic taker small enough that it consumes quantity without
    // removing an entire passive level from the displayed book.
    let count = 1;
    let buy_bot = &bots[taker_start + ((round as usize + market_index) % taker_count)];
    let sell_bot = &bots[taker_start + ((round as usize + market_index + 1) % taker_count)];
    let buy = submit_order(
        client, rest_url, buy_bot, market, round, 10_001, "BUY", buy_price, count, "IOC", run_id,
    )
    .await;
    let sell = submit_order(
        client, rest_url, sell_bot, market, round, 10_002, "SELL", sell_price, count, "IOC", run_id,
    )
    .await;
    (
        usize::from(buy.accepted) + usize::from(sell.accepted),
        buy.fill_count + sell.fill_count,
    )
}

#[allow(clippy::too_many_arguments)]
async fn submit_order(
    client: &Client,
    rest_url: &str,
    bot: &Bot,
    market: &Market,
    round: u64,
    sequence: u64,
    action: &'static str,
    price_ticks: i64,
    count: i64,
    tif: &'static str,
    run_id: &str,
) -> OrderOutcome {
    let client_order_id = format!(
        "bot-{}-{}-{}-{}-{}",
        run_id, bot.user_id, market.ticker, round, sequence
    );
    let request = OrderRequest {
        client_order_id: client_order_id.clone(),
        ticker: market.ticker.clone(),
        side: if market.kind == 2 { "LONG" } else { "YES" },
        action,
        price_ticks,
        count,
        tif,
        post_only: tif == "GTC",
        reduce_only: false,
        stp: "TAKER_AT_CROSS",
    };
    match post_json::<serde_json::Value>(
        client,
        &format!("{rest_url}/v1/orders"),
        Some(&bot.token),
        Some(&client_order_id),
        serde_json::to_value(request).expect("order request serializes"),
    )
    .await
    {
        Ok(response) => {
            let reject = response
                .get("reject_code")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            if !reject.is_empty() {
                tracing::debug!(user = %bot.user_id, ticker = %market.ticker, reject, "bot order rejected");
                OrderOutcome::default()
            } else {
                OrderOutcome {
                    accepted: true,
                    fill_count: response
                        .get("fills")
                        .and_then(|value| value.as_array())
                        .map_or(0, Vec::len),
                }
            }
        }
        Err(error) => {
            tracing::debug!(user = %bot.user_id, ticker = %market.ticker, error = %error, "bot order request failed");
            OrderOutcome::default()
        }
    }
}

async fn post_json<T: for<'de> Deserialize<'de>>(
    client: &Client,
    url: &str,
    token: Option<&str>,
    idempotency_key: Option<&str>,
    body: serde_json::Value,
) -> Result<T> {
    let mut request = client.post(url).json(&body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(key) = idempotency_key {
        request = request.header("Idempotency-Key", key);
    }
    let response = request.send().await.context("HTTP request failed")?;
    let status = response.status();
    let body = response.text().await.context("HTTP response read failed")?;
    if status != StatusCode::OK && !status.is_success() {
        anyhow::bail!("HTTP {}: {}", status, body);
    }
    serde_json::from_str(&body).with_context(|| format!("invalid JSON response from {url}"))
}

/// Which maker bot quotes a level. The nearest levels are hit by takers every
/// round, so a fixed bot per level would absorb all the fills, run out of
/// margin and leave the inner levels permanently rejected. Rotating by round
/// and market spreads that load across every maker.
fn maker_slot(level: usize, round: u64, market_index: usize, maker_count: usize) -> usize {
    (level - 1 + round as usize + market_index) % maker_count
}

fn price_step(market: &Market) -> i64 {
    market.tick_size.max(1)
}

fn bounded_book_levels(value: usize) -> usize {
    value.clamp(MIN_BOOK_LEVELS, MAX_BOOK_LEVELS)
}

fn quote_count(market: &Market, value: u64) -> i64 {
    let preferred = if market.kind == 2 {
        1
    } else {
        3 + (value % 4) as i64
    };
    let configured_limit = [market.max_order_size, market.position_limit_per_user]
        .into_iter()
        .filter(|limit| *limit > 0)
        .min();
    configured_limit
        .map_or(preferred, |limit| preferred.min(limit))
        .max(1)
}

fn fair_price(market: &Market, round: u64, market_index: usize) -> i64 {
    let min = market.min_price_ticks;
    let max = market.max_price_ticks;
    let width = max.saturating_sub(min);
    let center = min.saturating_add(width / 2);
    let hash = market.ticker.bytes().fold(0_u64, |state, byte| {
        state.wrapping_mul(31).wrapping_add(byte as u64)
    });
    let wave = ((round
        .wrapping_mul(37)
        .wrapping_add(hash)
        .wrapping_add(market_index as u64 * 17))
        % 161) as i64
        - 80;
    let swing = ((width as i128 * wave as i128) / 1000) as i64;
    align_price(market, center.saturating_add(swing))
}

fn align_price(market: &Market, value: i64) -> i64 {
    let min = market.min_price_ticks;
    let max = market.max_price_ticks;
    let tick = market.tick_size.max(1);
    let bounded = value.clamp(min, max);
    let offset = (bounded.saturating_sub(min) / tick).saturating_mul(tick);
    min.saturating_add(offset).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn market() -> Market {
        Market {
            ticker: "TEST".to_owned(),
            kind: 1,
            tick_size: 2,
            min_price_ticks: 1,
            max_price_ticks: 99,
            max_order_size: 250_000,
            position_limit_per_user: 100_000,
            close_at: None,
            expected_resolution_at: None,
        }
    }

    #[test]
    fn expired_markets_are_detected_by_close_then_resolution_time() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-06T00:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let mut m = market();
        assert!(!m.is_expired(now), "no times: still tradable");
        m.expected_resolution_at = Some("2026-10-01T00:00:00+00:00".to_owned());
        assert!(m.is_expired(now), "past resolution, no close time");
        m.close_at = Some("2026-12-01T00:00:00+00:00".to_owned());
        assert!(!m.is_expired(now), "close time in the future wins");
        m.close_at = Some("2026-11-05T23:59:59+00:00".to_owned());
        assert!(m.is_expired(now), "past close");
    }

    #[test]
    fn prices_stay_inside_contract_bounds_and_on_tick() {
        let market = market();
        for round in 0..100 {
            let price = fair_price(&market, round, 0);
            assert!((1..=99).contains(&price));
            assert_eq!((price - 1) % 2, 0);
        }
    }

    #[test]
    fn bot_count_is_clamped_to_demo_range() {
        assert_eq!(5_usize.clamp(MIN_BOTS, MAX_BOTS), 20);
        assert_eq!(30_usize.clamp(MIN_BOTS, MAX_BOTS), 30);
        assert_eq!(100_usize.clamp(MIN_BOTS, MAX_BOTS), 50);
    }

    #[test]
    fn book_depth_is_bounded_to_eight_through_twelve_levels() {
        assert_eq!(bounded_book_levels(1), MIN_BOOK_LEVELS);
        assert_eq!(bounded_book_levels(10), 10);
        assert_eq!(bounded_book_levels(99), MAX_BOOK_LEVELS);
    }

    #[test]
    fn quote_count_respects_contract_limits() {
        let mut market = market();
        assert_eq!(quote_count(&market, 0), 3);

        market.max_order_size = 2;
        assert_eq!(quote_count(&market, 0), 2);

        market.position_limit_per_user = 1;
        assert_eq!(quote_count(&market, 0), 1);
    }

    #[test]
    fn repair_prices_remain_passive_against_existing_book() {
        let market = market();
        let ask = BookLevel {
            price_ticks: 33,
            total_qty: 4,
        };
        let bid = BookLevel {
            price_ticks: 66,
            total_qty: 4,
        };
        assert_eq!(passive_bid_price(&market, 50, Some(&ask), 1), Some(31));
        assert_eq!(passive_bid_price(&market, 50, Some(&ask), 2), Some(29));
        assert_eq!(passive_ask_price(&market, 50, Some(&bid), 1), Some(67));
        assert_eq!(passive_ask_price(&market, 50, Some(&bid), 2), Some(69));
    }

    #[test]
    fn top_up_triggers_below_the_threshold_only() {
        assert!(needs_top_up(900_000, 20_000));
        assert!(needs_top_up(19_999_999_999, 20_000));
        assert!(!needs_top_up(20_000_000_000, 20_000));
        assert_eq!(cash_micro_usdc(&serde_json::json!({"cash_micro_usdc": 5})), Some(5));
        assert_eq!(cash_micro_usdc(&serde_json::json!({"cash_micro_usdc": "7"})), Some(7));
        assert_eq!(cash_micro_usdc(&serde_json::json!({})), None);
    }

    #[test]
    fn maker_rotation_spreads_the_nearest_level_across_all_makers() {
        let makers = 10;
        let mut seen = std::collections::HashSet::new();
        for round in 1..=makers as u64 {
            let slot = maker_slot(1, round, 0, makers);
            assert!(slot < makers);
            seen.insert(slot);
        }
        assert_eq!(seen.len(), makers);
        // Different levels in one round never share a bot.
        let slots: std::collections::HashSet<_> =
            (1..=8).map(|level| maker_slot(level, 7, 3, makers)).collect();
        assert_eq!(slots.len(), 8);
    }
}
