//! Chart endpoints: the market-implied result of an event's strike ladder, its history, the series curve
//! (realized and market-implied), and a market's order flow. Public, read-only. All maths lives in
//! `chart_math.rs`; this file only loads data and shapes the JSON.
//!
//! GET /v1/events/{event_ticker}/implied
//! GET /v1/events/{event_ticker}/implied/history?interval=1h&from=&to=&limit=
//! GET /v1/series/{series_ticker}/curve?limit=
//! GET /v1/markets/{ticker}/flow?interval=15m&from=&to=&limit=
//!
//! Current prices: the book mid when both sides are quoted, otherwise the last trade.

use super::*;
use crate::chart_math::{self, Comparator, FlowFill, SeriesEvent, StrikeQuote, StrikeRef};
use crate::expansion::interval_seconds;
use std::collections::BTreeMap;

const MAX_POINTS: i64 = 1_000;
/// Cap on fills read for one order-flow request.
const MAX_FLOW_FILLS: i64 = 50_000;
const MAX_SERIES_EVENTS: i64 = 200;

fn chart_db_error(error: sqlx::Error) -> Response {
    tracing::warn!(%error, "chart query failed");
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "could not read chart data")
}

fn parse_time(value: Option<&str>, name: &str) -> Result<Option<DateTime<Utc>>, Response> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(raw) => {
            if let Ok(seconds) = raw.parse::<i64>() {
                return DateTime::<Utc>::from_timestamp(seconds, 0)
                    .map(Some)
                    .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("invalid {name}")));
            }
            DateTime::parse_from_rfc3339(raw)
                .map(|v| Some(v.with_timezone(&Utc)))
                .map_err(|_| error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("{name} must be RFC 3339 or unix seconds")))
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct WindowQuery {
    interval: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
}

/// interval, from, to, limit -> (bucket seconds, from, to); `default_interval` when none is given.
fn window(query: &WindowQuery, default_interval: &str) -> Result<(String, i64, DateTime<Utc>, DateTime<Utc>), Response> {
    let interval = query.interval.clone().unwrap_or_else(|| default_interval.to_owned());
    let Some(seconds) = interval_seconds(&interval) else {
        return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "interval must be one of 1m, 5m, 15m, 1h, 4h, 1d"));
    };
    let limit = query.limit.unwrap_or(500).clamp(1, MAX_POINTS);
    let to = parse_time(query.to.as_deref(), "to")?.unwrap_or_else(Utc::now);
    let from = parse_time(query.from.as_deref(), "from")?.unwrap_or_else(|| to - chrono::Duration::seconds(seconds * limit));
    if from >= to {
        return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "from must be before to"));
    }
    Ok((interval, seconds, from, to))
}

// ---------------------------------------------------------------- loading

#[derive(Debug, Clone)]
pub(crate) struct EventRow {
    pub event_ticker: String,
    pub series_ticker: String,
    pub title: String,
    pub resolves_at: DateTime<Utc>,
    pub outcome_divider: i64,
}

/// A binary strike contract of an event (tickers that do not end in `-T{strike}` are skipped).
#[derive(Debug, Clone)]
pub(crate) struct StrikeRow {
    pub ticker: String,
    pub event_ticker: String,
    pub strike: f64,
    pub comparator: Comparator,
}

pub(crate) async fn load_event(pool: &PgPool, event_ticker: &str) -> Result<Option<EventRow>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT event_ticker, series_ticker, title, expected_resolution_at, COALESCE(outcome_divider, 1) AS divider \
         FROM refdata.events WHERE event_ticker = $1",
    )
    .bind(event_ticker)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| EventRow {
        event_ticker: r.get("event_ticker"),
        series_ticker: r.get("series_ticker"),
        title: r.get("title"),
        resolves_at: r.get("expected_resolution_at"),
        outcome_divider: r.get("divider"),
    }))
}

/// Strike contracts still trading or awaiting their result, for the given events.
pub(crate) async fn load_strikes(pool: &PgPool, event_tickers: &[String]) -> Result<Vec<StrikeRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT ticker, event_ticker, question, payoff_rule FROM refdata.contracts \
         WHERE event_ticker = ANY($1) AND kind::text = 'BINARY' \
           AND state::text IN ('LISTED', 'OPEN', 'HALTED', 'CLOSED', 'RESOLVING') \
         ORDER BY event_ticker, ticker",
    )
    .bind(event_tickers)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let ticker: String = r.get("ticker");
            let strike = chart_math::strike_from_ticker(&ticker)?;
            let question: Option<String> = r.get("question");
            let rule: Option<Value> = r.get("payoff_rule");
            let comparator = chart_math::comparator_of(rule.as_ref(), question.as_deref().unwrap_or(""))?;
            Some(StrikeRow { ticker, event_ticker: r.get("event_ticker"), strike, comparator })
        })
        .collect())
}

/// Last trade price (ticks) of each ticker that has traded.
pub(crate) async fn last_prices(pool: &PgPool, tickers: &[String]) -> Result<BTreeMap<String, f64>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT DISTINCT ON (ticker) ticker, price_ticks FROM orders.fills WHERE ticker = ANY($1) ORDER BY ticker, global_seq DESC",
    )
    .bind(tickers)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| (r.get::<String, _>("ticker"), r.get::<i64, _>("price_ticks") as f64)).collect())
}

/// Candle closes per ticker: the last trade price in each bucket, unix ms.
pub(crate) async fn closes(
    pool: &PgPool,
    tickers: &[String],
    seconds: i64,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<BTreeMap<String, Vec<(i64, f64)>>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT ticker, bucket, (array_agg(price_ticks ORDER BY global_seq DESC))[1] AS close \
         FROM (SELECT ticker, date_bin(make_interval(secs => $2), created_at, TIMESTAMPTZ '1970-01-01') AS bucket, price_ticks, global_seq \
               FROM orders.fills WHERE ticker = ANY($1) AND created_at >= $3 AND created_at < $4) f \
         GROUP BY ticker, bucket ORDER BY ticker, bucket",
    )
    .bind(tickers)
    .bind(seconds as f64)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    let mut out: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    for r in rows {
        out.entry(r.get("ticker"))
            .or_default()
            .push((r.get::<DateTime<Utc>, _>("bucket").timestamp_millis(), r.get::<i64, _>("close") as f64));
    }
    Ok(out)
}

/// Finalized numeric results by event.
pub(crate) async fn finalized_results(pool: &PgPool, event_tickers: &[String]) -> Result<BTreeMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT event_ticker, numeric_value FROM oracle.resolutions \
         WHERE event_ticker = ANY($1) AND status = 'FINALIZED' AND numeric_value IS NOT NULL",
    )
    .bind(event_tickers)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| (r.get::<String, _>("event_ticker"), r.get::<i64, _>("numeric_value"))).collect())
}

pub(crate) async fn flow_fills(pool: &PgPool, ticker: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<FlowFill>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT created_at, price_ticks, count, taker_side, taker_action FROM orders.fills \
         WHERE ticker = $1 AND created_at >= $2 AND created_at < $3 ORDER BY global_seq LIMIT $4",
    )
    .bind(ticker)
    .bind(from)
    .bind(to)
    .bind(MAX_FLOW_FILLS)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|r| FlowFill {
            ts: r.get::<DateTime<Utc>, _>("created_at").timestamp_millis(),
            price_ticks: r.get("price_ticks"),
            count: r.get("count"),
            taker_side: r.get("taker_side"),
            taker_action: r.get("taker_action"),
        })
        .collect())
}

/// Current price of each ticker: book mid when both sides are quoted, else last trade. Also says which.
async fn current_prices(state: &AppState, tickers: &[String]) -> Result<BTreeMap<String, (f64, &'static str)>, sqlx::Error> {
    let mut out: BTreeMap<String, (f64, &'static str)> =
        last_prices(&state.pool, tickers).await?.into_iter().map(|(t, p)| (t, (p, "last_trade"))).collect();
    // Ask the matching engine for every book at once.
    let mut tasks = tokio::task::JoinSet::new();
    for t in tickers {
        let me = state.me.clone();
        let t = t.clone();
        tasks.spawn(async move { (t.clone(), me.get_book_snapshot(t, 1).await.ok()) });
    }
    let mut books = Vec::with_capacity(tickers.len());
    while let Some(done) = tasks.join_next().await {
        if let Ok(pair) = done {
            books.push(pair);
        }
    }
    for (ticker, snapshot) in books {
        let Some(s) = snapshot else { continue };
        if let Some(mid) = chart_math::mid_ticks(s.bids.first().map(|l| l.price_ticks), s.asks.first().map(|l| l.price_ticks)) {
            out.insert(ticker, (mid, "book_mid"));
        }
    }
    Ok(out)
}

fn quotes(strikes: &[StrikeRow], prices: &BTreeMap<String, (f64, &'static str)>) -> Vec<StrikeQuote> {
    strikes
        .iter()
        .map(|s| StrikeQuote { ticker: s.ticker.clone(), strike: s.strike, comparator: s.comparator, price_ticks: prices.get(&s.ticker).map(|p| p.0) })
        .collect()
}

// ---------------------------------------------------------------- handlers

/// The event's strikes with their current prices, and the result they imply.
pub(crate) async fn event_implied(State(state): State<AppState>, Path(event_ticker): Path<String>) -> Response {
    let event = match load_event(&state.pool, &event_ticker).await {
        Ok(Some(e)) => e,
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "event not found"),
        Err(error) => return chart_db_error(error),
    };
    let strikes = match load_strikes(&state.pool, std::slice::from_ref(&event_ticker)).await {
        Ok(s) => s,
        Err(error) => return chart_db_error(error),
    };
    let tickers: Vec<String> = strikes.iter().map(|s| s.ticker.clone()).collect();
    let prices = match current_prices(&state, &tickers).await {
        Ok(p) => p,
        Err(error) => return chart_db_error(error),
    };
    let implied = chart_math::implied_from_strikes(&quotes(&strikes, &prices));
    Json(json!({
        "event_ticker": event.event_ticker,
        "series_ticker": event.series_ticker,
        "title": event.title,
        "expected_resolution_at": event.resolves_at,
        "strikes": strikes.iter().map(|s| {
            let p = prices.get(&s.ticker);
            json!({"ticker": s.ticker, "strike": s.strike, "comparator": s.comparator, "price_ticks": p.map(|p| p.0), "price_source": p.map(|p| p.1)})
        }).collect::<Vec<_>>(),
        "implied": implied,
    }))
    .into_response()
}

/// The implied result over time, one point per bucket in which a strike traded, ending at current prices.
pub(crate) async fn event_implied_history(
    State(state): State<AppState>,
    Path(event_ticker): Path<String>,
    Query(query): Query<WindowQuery>,
) -> Response {
    let (interval, seconds, from, to) = match window(&query, "1h") {
        Ok(w) => w,
        Err(response) => return response,
    };
    let strikes = match load_strikes(&state.pool, std::slice::from_ref(&event_ticker)).await {
        Ok(s) => s,
        Err(error) => return chart_db_error(error),
    };
    if strikes.is_empty() {
        return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "event has no strike contracts");
    }
    let tickers: Vec<String> = strikes.iter().map(|s| s.ticker.clone()).collect();
    let (closes, prices) = match tokio::try_join!(closes(&state.pool, &tickers, seconds, from, to), current_prices(&state, &tickers)) {
        Ok(v) => v,
        Err(error) => return chart_db_error(error),
    };
    let refs: Vec<StrikeRef> = strikes.iter().map(|s| StrikeRef { ticker: s.ticker.clone(), strike: s.strike, comparator: s.comparator }).collect();
    let now_prices: BTreeMap<String, f64> = prices.into_iter().map(|(t, (p, _))| (t, p)).collect();
    // Only append "now" when the window reaches the present.
    let now = (to >= Utc::now() - chrono::Duration::seconds(seconds)).then(|| (Utc::now().timestamp_millis(), &now_prices));
    let points = chart_math::implied_history(&refs, &closes, now);
    Json(json!({
        "event_ticker": event_ticker,
        "interval": interval,
        "interval_seconds": seconds,
        // With one strike the values are its chance in percent; otherwise in the strikes' own unit.
        "unit": if refs.len() == 1 { "percent" } else { "strike" },
        "points": points,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct CurveQuery {
    limit: Option<i64>,
}

/// One point per event of the series: the finalized result, or the market-implied value of its strikes.
pub(crate) async fn series_curve(State(state): State<AppState>, Path(series_ticker): Path<String>, Query(query): Query<CurveQuery>) -> Response {
    let limit = query.limit.unwrap_or(100).clamp(1, MAX_SERIES_EVENTS);
    let rows = match sqlx::query(
        "SELECT event_ticker, series_ticker, title, expected_resolution_at, COALESCE(outcome_divider, 1) AS divider \
         FROM refdata.events WHERE series_ticker = $1 ORDER BY expected_resolution_at DESC LIMIT $2",
    )
    .bind(&series_ticker)
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return chart_db_error(error),
    };
    let events: Vec<EventRow> = rows
        .iter()
        .map(|r| EventRow {
            event_ticker: r.get("event_ticker"),
            series_ticker: r.get("series_ticker"),
            title: r.get("title"),
            resolves_at: r.get("expected_resolution_at"),
            outcome_divider: r.get("divider"),
        })
        .collect();
    let event_tickers: Vec<String> = events.iter().map(|e| e.event_ticker.clone()).collect();
    let (results, strikes) = match tokio::try_join!(finalized_results(&state.pool, &event_tickers), load_strikes(&state.pool, &event_tickers)) {
        Ok(v) => v,
        Err(error) => return chart_db_error(error),
    };
    // Price only the strikes of events without a final result.
    let open: Vec<StrikeRow> = strikes.into_iter().filter(|s| !results.contains_key(&s.event_ticker)).collect();
    let tickers: Vec<String> = open.iter().map(|s| s.ticker.clone()).collect();
    let prices = match current_prices(&state, &tickers).await {
        Ok(p) => p,
        Err(error) => return chart_db_error(error),
    };
    let inputs: Vec<SeriesEvent> = events
        .iter()
        .map(|e| {
            let own: Vec<StrikeRow> = open.iter().filter(|s| s.event_ticker == e.event_ticker).cloned().collect();
            SeriesEvent {
                event_ticker: e.event_ticker.clone(),
                title: e.title.clone(),
                resolves_at: e.resolves_at.timestamp_millis(),
                finalized_value: results.get(&e.event_ticker).copied(),
                outcome_divider: e.outcome_divider,
                strikes: quotes(&own, &prices),
            }
        })
        .collect();
    let curve = chart_math::series_curve(&inputs);
    Json(json!({"series_ticker": series_ticker, "realized": curve.realized, "implied": curve.implied})).into_response()
}

/// Yes buying vs No buying per bucket, with the running net, from the market's fills.
pub(crate) async fn market_flow(State(state): State<AppState>, Path(ticker): Path<String>, Query(query): Query<WindowQuery>) -> Response {
    let (interval, seconds, from, to) = match window(&query, "15m") {
        Ok(w) => w,
        Err(response) => return response,
    };
    let fills = match flow_fills(&state.pool, &ticker, from, to).await {
        Ok(f) => f,
        Err(error) => return chart_db_error(error),
    };
    let truncated = fills.len() as i64 >= MAX_FLOW_FILLS;
    let buckets = chart_math::order_flow(&fills, seconds * 1_000, sarvex_me_client::BINARY_PAYOUT_TICKS);
    Json(json!({
        "ticker": ticker,
        "interval": interval,
        "interval_seconds": seconds,
        "from": from,
        "to": to,
        "truncated": truncated,
        "buckets": buckets,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    //! Loaders against a real database: set GW_TEST_DATABASE_URL to a migrated, seeded database.
    use super::*;
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn loaders_read_strikes_prices_closes_results_and_flow() {
        let Ok(url) = std::env::var("GW_TEST_DATABASE_URL") else {
            eprintln!("skipped: GW_TEST_DATABASE_URL not set");
            return;
        };
        let pool = PgPoolOptions::new().max_connections(2).connect(&url).await.unwrap();
        let ev = "ZCHART-26DEC";
        for q in [
            "DELETE FROM orders.fills WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM orders.orders WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM oracle.resolutions WHERE event_ticker LIKE 'ZCHART-%'",
            "DELETE FROM refdata.contract_state_history WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM refdata.contracts WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM refdata.events WHERE event_ticker LIKE 'ZCHART-%'",
        ] {
            sqlx::query(q).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO refdata.events (event_ticker, series_ticker, title, expected_resolution_at, outcome_divider) VALUES ($1, 'USCPIYOY', 'Chart test', now() + interval '30 days', 100), ('ZCHART-26NOV', 'USCPIYOY', 'Chart test past', now() - interval '1 day', 100)")
            .bind(ev).execute(&pool).await.unwrap();
        for (k, lo) in [("3.00", 301), ("3.50", 351)] {
            sqlx::query(
                "INSERT INTO refdata.contracts (ticker, event_ticker, series_ticker, kind, state, question, tick_size, min_price_ticks, max_price_ticks, max_order_size, position_limit_per_user, divider, close_at, expected_resolution_at, settlement_source, payoff_rule) \
                 VALUES ($1, $2, 'USCPIYOY', 'BINARY', 'OPEN', $3, 1, 1, 99, 1000, 1000, 100, now() + interval '30 days', now() + interval '30 days', 'test', $4)",
            )
            .bind(format!("SX-{ev}-T{k}"))
            .bind(ev)
            .bind(format!("Will CPI be above {k}%?"))
            .bind(json!({"type": "range", "lo": lo, "hi": null, "outcome_divider": 100}))
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO oracle.resolutions (event_ticker, status, numeric_value, finalized_at) VALUES ('ZCHART-26NOV', 'FINALIZED', 325, now())").execute(&pool).await.unwrap();
        // Two fills on the 3.00 strike, one on 3.50 (orders must exist for the foreign keys).
        let seq0: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(global_seq), 0) + 1000 FROM orders.fills").fetch_one(&pool).await.unwrap();
        for (i, (k, price, side, action, mins)) in [("3.00", 70i64, 1i32, 1i32, 30i64), ("3.00", 66, 2, 1, 10), ("3.50", 40, 1, 1, 20)].into_iter().enumerate() {
            let ticker = format!("SX-{ev}-T{k}");
            let oid = format!("zchart-o-{i}");
            sqlx::query("INSERT INTO orders.orders (order_id, user_id, client_order_id, ticker, side, action, price_ticks, count, tif, status) VALUES ($1, 'zchart-user', $1, $2, 1, 1, $3, 1, 1, 'FILLED') ON CONFLICT DO NOTHING")
                .bind(&oid).bind(&ticker).bind(price).execute(&pool).await.unwrap();
            sqlx::query(
                "INSERT INTO orders.fills (fill_id, ticker, global_seq, contract_seq, maker_order_id, taker_order_id, maker_user_id, taker_user_id, maker_side, maker_action, taker_side, taker_action, price_ticks, count, aggressor_side, created_at) \
                 VALUES ($1, $2, $3, $3, $4, $4, 'm', 't', 1, 2, $5, $6, $7, 10, $5, now() - make_interval(mins => $8::int))",
            )
            .bind(format!("zchart-f-{i}")).bind(&ticker).bind(seq0 + i as i64).bind(&oid).bind(side).bind(action).bind(price).bind(mins as i32)
            .execute(&pool).await.unwrap();
        }

        let event = load_event(&pool, ev).await.unwrap().unwrap();
        assert_eq!(event.outcome_divider, 100);
        let strikes = load_strikes(&pool, &[ev.to_owned()]).await.unwrap();
        assert_eq!(strikes.iter().map(|s| s.strike).collect::<Vec<_>>(), vec![3.0, 3.5]);
        assert!(strikes.iter().all(|s| s.comparator == Comparator::Above));
        let tickers: Vec<String> = strikes.iter().map(|s| s.ticker.clone()).collect();
        let last = last_prices(&pool, &tickers).await.unwrap();
        assert_eq!(last.get(&tickers[0]), Some(&66.0));
        let to = Utc::now() + chrono::Duration::minutes(1);
        let c = closes(&pool, &tickers, 300, to - chrono::Duration::hours(2), to).await.unwrap();
        assert_eq!(c.get(&tickers[0]).map(Vec::len), Some(2));
        let results = finalized_results(&pool, &["ZCHART-26NOV".to_owned(), ev.to_owned()]).await.unwrap();
        assert_eq!(results.get("ZCHART-26NOV"), Some(&325));
        let fills = flow_fills(&pool, &tickers[0], to - chrono::Duration::hours(2), to).await.unwrap();
        let flow = chart_math::order_flow(&fills, 3_600_000, 100);
        let yes: i64 = flow.iter().map(|b| b.yes_micro_usdc).sum();
        let no: i64 = flow.iter().map(|b| b.no_micro_usdc).sum();
        assert_eq!((yes, no), (7_000_000, 3_400_000)); // 10 x 70c Yes; 10 x (100 - 66)c No

        // End to end through the maths: strikes priced by last trade imply a value between the strikes.
        let prices: BTreeMap<String, (f64, &'static str)> = last.into_iter().map(|(t, p)| (t, (p, "last_trade"))).collect();
        let implied = chart_math::implied_from_strikes(&quotes(&strikes, &prices)).unwrap();
        assert!(implied.expected > 2.75 && implied.expected < 3.75, "{}", implied.expected);

        for q in [
            "DELETE FROM orders.fills WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM orders.orders WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM oracle.resolutions WHERE event_ticker LIKE 'ZCHART-%'",
            "DELETE FROM refdata.contract_state_history WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM refdata.contracts WHERE ticker LIKE 'SX-ZCHART-%'",
            "DELETE FROM refdata.events WHERE event_ticker LIKE 'ZCHART-%'",
        ] {
            sqlx::query(q).execute(&pool).await.unwrap();
        }
    }
}
