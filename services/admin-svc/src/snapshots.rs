//! Order book snapshots for the operators' history: once a minute, depth 10 for every open contract,
//! read from me-core one ticker at a time spread across the minute so the matching engine never sees a
//! burst. Rows older than 90 days are deleted hourly. Without `ME_CORE_ADDR` the job does not run.

use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

pub const DEPTH: i32 = 10;
pub const RETENTION_DAYS: i32 = 90;

/// One row's worth of numbers from the levels returned for each side: `(price_ticks, qty, orders)`.
#[derive(Debug, PartialEq)]
pub struct Summary {
    pub best_bid: Option<i32>,
    pub best_ask: Option<i32>,
    pub bid_depth: i64,
    pub ask_depth: i64,
    pub bid_levels: Value,
    pub ask_levels: Value,
}

fn levels_json(levels: &[(i64, i64, i64)]) -> Value {
    Value::Array(levels.iter().map(|(price, qty, orders)| json!({"price_ticks": price, "total_qty": qty, "order_count": orders})).collect())
}

pub fn summarize(bids: &[(i64, i64, i64)], asks: &[(i64, i64, i64)]) -> Summary {
    Summary {
        best_bid: bids.first().and_then(|l| i32::try_from(l.0).ok()),
        best_ask: asks.first().and_then(|l| i32::try_from(l.0).ok()),
        bid_depth: bids.iter().map(|l| l.1).sum(),
        ask_depth: asks.iter().map(|l| l.1).sum(),
        bid_levels: levels_json(bids),
        ask_levels: levels_json(asks),
    }
}

pub fn spawn(pool: PgPool) {
    let interval = std::env::var("ADMIN_BOOK_SNAPSHOT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60);
    let Some(address) = std::env::var("ME_CORE_ADDR")
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        tracing::info!("ME_CORE_ADDR is not set: book snapshots are off");
        return;
    };
    if interval == 0 {
        tracing::info!("ADMIN_BOOK_SNAPSHOT_SECS=0: book snapshots are off");
        return;
    }
    let client = match sarvex_me_client::MeCoreClient::connect_lazy(address, Duration::from_secs(2))
    {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "book snapshots are off: cannot set up the me-core client");
            return;
        }
    };
    tokio::spawn(run(pool, client, Duration::from_secs(interval)));
}

async fn run(pool: PgPool, client: sarvex_me_client::MeCoreClient, every: Duration) {
    let mut last_prune = std::time::Instant::now() - Duration::from_secs(3600);
    loop {
        let started = tokio::time::Instant::now();
        match sqlx::query_scalar::<_, String>(
            "SELECT ticker FROM refdata.contracts WHERE state = 'OPEN' ORDER BY ticker",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(tickers) if !tickers.is_empty() => {
                // One ticker every `every / N`, capped so a short list does not stretch past the interval.
                let gap = every / tickers.len() as u32;
                for ticker in tickers {
                    snapshot_one(&pool, &client, &ticker).await;
                    tokio::time::sleep(gap).await;
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "book snapshots: cannot list open contracts"),
        }
        if last_prune.elapsed() >= Duration::from_secs(3600) {
            last_prune = std::time::Instant::now();
            match sqlx::query("DELETE FROM admin.book_snapshots WHERE taken_at < now() - make_interval(days => $1)").bind(RETENTION_DAYS).execute(&pool).await {
                Ok(done) if done.rows_affected() > 0 => tracing::info!(rows = done.rows_affected(), "pruned old book snapshots"),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "book snapshots: prune failed"),
            }
        }
        tokio::time::sleep_until(started + every).await;
    }
}

async fn snapshot_one(pool: &PgPool, client: &sarvex_me_client::MeCoreClient, ticker: &str) {
    let snapshot = match client.get_book_snapshot(ticker, DEPTH).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::warn!(%ticker, %error, "book snapshot failed");
            return;
        }
    };
    let bids: Vec<(i64, i64, i64)> = snapshot
        .bids
        .iter()
        .map(|l| (l.price_ticks, l.total_qty, i64::from(l.order_count)))
        .collect();
    let asks: Vec<(i64, i64, i64)> = snapshot
        .asks
        .iter()
        .map(|l| (l.price_ticks, l.total_qty, i64::from(l.order_count)))
        .collect();
    let summary = summarize(&bids, &asks);
    let result = sqlx::query(
        "INSERT INTO admin.book_snapshots (ticker, taken_at, best_bid_ticks, best_ask_ticks, bid_depth, ask_depth, bid_levels, ask_levels) \
         VALUES ($1, date_trunc('minute', now()), $2, $3, $4, $5, $6, $7) ON CONFLICT (ticker, taken_at) DO NOTHING",
    )
    .bind(ticker)
    .bind(summary.best_bid)
    .bind(summary.best_ask)
    .bind(summary.bid_depth)
    .bind(summary.ask_depth)
    .bind(&summary.bid_levels)
    .bind(&summary.ask_levels)
    .execute(pool)
    .await;
    if let Err(error) = result {
        tracing::warn!(%ticker, %error, "could not store book snapshot");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_book_is_summarised_best_first_with_depth_and_levels() {
        let s = summarize(
            &[(48, 10, 2), (47, 5, 1)],
            &[(52, 7, 1), (53, 3, 1), (54, 1, 1)],
        );
        assert_eq!((s.best_bid, s.best_ask), (Some(48), Some(52)));
        assert_eq!((s.bid_depth, s.ask_depth), (15, 11));
        assert_eq!(
            s.bid_levels[0],
            json!({"price_ticks": 48, "total_qty": 10, "order_count": 2})
        );
        assert_eq!(s.ask_levels.as_array().unwrap().len(), 3);
    }

    #[test]
    fn an_empty_side_has_no_best_price_and_no_depth() {
        let s = summarize(&[], &[(60, 4, 1)]);
        assert_eq!((s.best_bid, s.best_ask, s.bid_depth), (None, Some(60), 0));
        assert_eq!(s.bid_levels, json!([]));
    }
}
