//! Best bid / ask history, so the price chart can draw the real bid-ask band and the true mid.
//!
//! A background task samples the top of every OPEN market's book once a minute and stores a row in
//! `charts.quote_history` whenever the quote differs from the last one stored for that market (plus a row
//! at least every 15 minutes, so a quiet market still shows it was alive). Rows older than 30 days are pruned.
//!
//! GET /v1/markets/{ticker}/quotes?interval=1h&from=&to=&limit=
//!   Per bucket the last quote in it: { ts, bid, ask, mid }, oldest first. `seed` is the last quote before
//!   `from` (or null) so a chart can carry it into the first buckets. bid / ask are cents (ticks); null when
//!   that side of the book was empty. `mid` is only set when both sides were quoted.

use super::*;
use crate::expansion::interval_seconds;
use std::collections::HashMap;

const SAMPLE_EVERY: Duration = Duration::from_secs(60);
const HEARTBEAT_SECS: i64 = 15 * 60;
const KEEP_DAYS: i64 = 30;
const PRUNE_EVERY: u64 = 60;
const MAX_QUOTES: i64 = 1_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Quote {
    bid: Option<i32>,
    ask: Option<i32>,
}

/// Whether a sample should be written: the quote changed, or the last row is older than the heartbeat.
fn should_store(last: Option<(Quote, i64)>, now: Quote, now_secs: i64) -> bool {
    match last {
        None => true,
        Some((quote, at)) => quote != now || now_secs - at >= HEARTBEAT_SECS,
    }
}

async fn open_tickers(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT ticker FROM refdata.contracts WHERE state = 'OPEN' ORDER BY ticker")
        .fetch_all(pool)
        .await
}

async fn sample_once(state: &AppState, last: &mut HashMap<String, (Quote, i64)>) -> Result<usize, sqlx::Error> {
    let tickers = open_tickers(&state.pool).await?;
    let now = Utc::now();
    let mut tasks = tokio::task::JoinSet::new();
    for ticker in tickers.iter().cloned() {
        let me = state.me.clone();
        tasks.spawn(async move {
            let snapshot = me.get_book_snapshot(ticker.clone(), 1).await.ok();
            (ticker, snapshot)
        });
    }
    let mut written = 0;
    while let Some(joined) = tasks.join_next().await {
        let Ok((ticker, Some(snapshot))) = joined else { continue };
        let quote = Quote {
            bid: snapshot.bids.first().map(|level| level.price_ticks as i32),
            ask: snapshot.asks.first().map(|level| level.price_ticks as i32),
        };
        if !should_store(last.get(&ticker).copied(), quote, now.timestamp()) {
            continue;
        }
        sqlx::query("INSERT INTO charts.quote_history (ticker, ts, bid, ask) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING")
            .bind(&ticker)
            .bind(now)
            .bind(quote.bid)
            .bind(quote.ask)
            .execute(&state.pool)
            .await?;
        last.insert(ticker, (quote, now.timestamp()));
        written += 1;
    }
    Ok(written)
}

pub(crate) async fn run_sampler(state: AppState) {
    let mut ticker = tokio::time::interval(SAMPLE_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: HashMap<String, (Quote, i64)> = HashMap::new();
    let mut ticks = 0u64;
    let mut failures = 0u32;
    loop {
        ticker.tick().await;
        ticks += 1;
        if ticks % PRUNE_EVERY == 1 {
            let cutoff = Utc::now() - chrono::Duration::days(KEEP_DAYS);
            if let Err(error) = sqlx::query("DELETE FROM charts.quote_history WHERE ts < $1").bind(cutoff).execute(&state.pool).await {
                tracing::warn!(%error, "quote history pruning failed");
            }
        }
        match sample_once(&state, &mut last).await {
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures == 1 || failures % 30 == 0 {
                    tracing::warn!(%error, "quote sampler failed; will retry");
                }
            }
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct QuotesQuery {
    interval: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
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

fn quote_json(ts: DateTime<Utc>, bid: Option<i32>, ask: Option<i32>) -> Value {
    let mid = match (bid, ask) {
        (Some(b), Some(a)) => Some((f64::from(b) + f64::from(a)) / 2.0),
        _ => None,
    };
    json!({ "ts": ts, "bid": bid, "ask": ask, "mid": mid })
}

pub(crate) async fn market_quotes(State(state): State<AppState>, Path(ticker): Path<String>, Query(query): Query<QuotesQuery>) -> Response {
    let interval = query.interval.clone().unwrap_or_else(|| "15m".to_owned());
    let Some(seconds) = interval_seconds(&interval) else {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "interval must be one of 1m, 5m, 15m, 1h, 4h, 1d");
    };
    let limit = query.limit.unwrap_or(500).clamp(1, MAX_QUOTES);
    let to = match parse_time(query.to.as_deref(), "to") {
        Ok(v) => v.unwrap_or_else(Utc::now),
        Err(r) => return r,
    };
    let from = match parse_time(query.from.as_deref(), "from") {
        Ok(v) => v.unwrap_or_else(|| to - chrono::Duration::seconds(seconds * limit)),
        Err(r) => return r,
    };
    if from >= to {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "from must be before to");
    }
    let rows = sqlx::query(
        "SELECT bucket, (array_agg(bid ORDER BY ts DESC))[1] AS bid, (array_agg(ask ORDER BY ts DESC))[1] AS ask \
         FROM (SELECT date_bin(make_interval(secs => $2), ts, TIMESTAMPTZ '1970-01-01') AS bucket, bid, ask, ts \
               FROM charts.quote_history WHERE ticker=$1 AND ts >= $3 AND ts < $4) q \
         GROUP BY bucket ORDER BY bucket DESC LIMIT $5",
    )
    .bind(&ticker)
    .bind(seconds as f64)
    .bind(from)
    .bind(to)
    .bind(limit)
    .fetch_all(&state.pool)
    .await;
    let seed = sqlx::query("SELECT ts, bid, ask FROM charts.quote_history WHERE ticker=$1 AND ts < $2 ORDER BY ts DESC LIMIT 1")
        .bind(&ticker)
        .bind(from)
        .fetch_optional(&state.pool)
        .await;
    match (rows, seed) {
        (Ok(rows), Ok(seed)) => {
            let mut quotes: Vec<Value> = rows
                .iter()
                .map(|row| quote_json(row.get("bucket"), row.get("bid"), row.get("ask")))
                .collect();
            quotes.reverse();
            let seed = seed.map(|row| quote_json(row.get("ts"), row.get("bid"), row.get("ask")));
            Json(json!({
                "ticker": ticker,
                "interval": interval,
                "interval_seconds": seconds,
                "from": from,
                "to": to,
                "seed": seed,
                "quotes": quotes,
            }))
            .into_response()
        }
        (Err(error), _) | (_, Err(error)) => {
            tracing::warn!(%error, "quote history query failed");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "could not read quote history")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_first_changed_and_stale_quotes_only() {
        let q = |bid, ask| Quote { bid, ask };
        assert!(should_store(None, q(Some(40), Some(44)), 1_000));
        assert!(!should_store(Some((q(Some(40), Some(44)), 1_000)), q(Some(40), Some(44)), 1_060));
        assert!(should_store(Some((q(Some(40), Some(44)), 1_000)), q(Some(41), Some(44)), 1_060));
        assert!(should_store(Some((q(Some(40), Some(44)), 1_000)), q(None, Some(44)), 1_060));
        assert!(should_store(Some((q(Some(40), Some(44)), 1_000)), q(Some(40), Some(44)), 1_000 + HEARTBEAT_SECS));
    }

    #[test]
    fn mid_needs_both_sides() {
        let ts = Utc::now();
        assert_eq!(quote_json(ts, Some(40), Some(45))["mid"], json!(42.5));
        assert!(quote_json(ts, None, Some(45))["mid"].is_null());
    }
}
