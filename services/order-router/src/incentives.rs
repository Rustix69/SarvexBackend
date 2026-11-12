//! Maker incentive payouts.
//!
//! Makers pay no fee and earn `MAKER_INCENTIVE_BPS` of the notional they provided
//! (`sarvex_domain::fees`). Once a UTC day is complete, each maker's notional for that day is
//! summed from the fee journal and paid in one ledger transaction per maker:
//! `EXPENSE:MAKER_INCENTIVES` → the maker's cash.
//!
//! Run it as a one-off or from cron:
//!
//! ```text
//! order-router pay-maker-incentives [YYYY-MM-DD|yesterday] [--apply] [--force]
//! ```
//!
//! Without `--apply` it only reports what it would pay. Or set `MAKER_INCENTIVE_AUTOPAY=true`
//! and the router pays yesterday on its own.
//!
//! Safe to run twice: the amount is stored in `orders.maker_incentives` before money moves and
//! reused afterwards, and the ledger key `maker-incentive:{date}:{user}` is unique per day.
//! Trades a user makes against themselves earn nothing.

use crate::posting::{cash_account, post_transaction};
use chrono::NaiveDate;
use sarvex_contracts::sarvex::v1::ledger_client::LedgerClient;
use sarvex_domain::fees::{FeeSchedule, MAKER_INCENTIVE_EXPENSE_ACCOUNT};
use sqlx::{PgPool, Row};
use std::time::Duration;
use tonic::{transport::Channel, Status};

fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct IncentiveRow {
    pub user_id: String,
    pub maker_notional_micro_usdc: i64,
    pub maker_fills: i64,
    pub incentive_bps: i64,
    pub incentive_micro_usdc: i64,
    /// Paid before this run started.
    pub already_paid: bool,
    /// Paid (or recorded as zero) by this run.
    pub paid_now: bool,
    /// Why this maker could not be paid in this run; the stored plan stays unpaid and the
    /// next run retries it. One maker's failure never stops the others.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IncentiveReport {
    pub date: NaiveDate,
    pub applied: bool,
    pub rows: Vec<IncentiveRow>,
}

impl IncentiveReport {
    pub fn total_incentive(&self) -> i64 {
        self.rows.iter().map(|row| row.incentive_micro_usdc).sum()
    }
    pub fn paid_now_total(&self) -> i64 {
        self.rows.iter().filter(|row| row.paid_now).map(|row| row.incentive_micro_usdc).sum()
    }
    pub fn failed(&self) -> usize {
        self.rows.iter().filter(|row| row.error.is_some()).count()
    }
}

/// Which day to pay: an explicit `YYYY-MM-DD`, or `yesterday` (the default). The day must be
/// over, so today and future dates are refused unless `force` is set.
pub fn resolve_date(arg: Option<&str>, today: NaiveDate, force: bool) -> Result<NaiveDate, String> {
    let date = match arg.map(str::trim).filter(|value| !value.is_empty() && !value.starts_with("--")) {
        None | Some("yesterday") => today.pred_opt().ok_or_else(|| "no previous day".to_owned())?,
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| format!("'{value}' is not a date; use YYYY-MM-DD or 'yesterday'"))?,
    };
    if date >= today && !force {
        return Err(format!("{date} is not over yet (UTC); incentives are paid for complete days. Use --force to override."));
    }
    Ok(date)
}

/// Fills of the day whose money has not been posted yet. The day is not ready while this is
/// above zero, because their notional is not in the fee journal.
pub async fn unposted_fills(pool: &PgPool, date: NaiveDate) -> Result<i64, Status> {
    sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM orders.fills f JOIN orders.fill_posting_outbox o ON o.fill_id = f.fill_id \
         WHERE o.status <> 'POSTED' AND (f.created_at AT TIME ZONE 'utc')::date = $1",
    )
    .bind(date)
    .fetch_one(pool)
    .await
    .map_err(internal)
}

/// Computes each maker's incentive for `date` and, when `apply` is set, records and pays it.
pub async fn pay_maker_incentives(pool: &PgPool, ledger: &LedgerClient<Channel>, date: NaiveDate, apply: bool) -> Result<IncentiveReport, Status> {
    let schedule = FeeSchedule::current();
    let makers = sqlx::query(
        "SELECT ff.user_id, COALESCE(SUM(ff.notional_micro_usdc), 0)::BIGINT AS notional, COUNT(*)::BIGINT AS fills \
         FROM orders.fill_fees ff JOIN orders.fills f ON f.fill_id = ff.fill_id \
         WHERE ff.party = 'maker' AND f.maker_user_id <> f.taker_user_id AND (f.created_at AT TIME ZONE 'utc')::date = $1 \
         GROUP BY ff.user_id ORDER BY ff.user_id",
    )
    .bind(date)
    .fetch_all(pool)
    .await
    .map_err(internal)?;

    let mut rows = Vec::with_capacity(makers.len());
    for maker in makers {
        let user_id: String = maker.get("user_id");
        let notional: i64 = maker.get("notional");
        let fills: i64 = maker.get("fills");
        let mut row = IncentiveRow {
            incentive_micro_usdc: schedule.maker_incentive_micro(notional),
            incentive_bps: schedule.maker_incentive_bps,
            maker_notional_micro_usdc: notional,
            maker_fills: fills,
            already_paid: false,
            paid_now: false,
            error: None,
            user_id,
        };
        // A stored plan always wins over a fresh calculation.
        let stored = sqlx::query("SELECT maker_notional_micro_usdc, maker_fills, incentive_bps, incentive_micro_usdc, paid_at IS NOT NULL AS paid FROM orders.maker_incentives WHERE incentive_date = $1 AND user_id = $2")
            .bind(date)
            .bind(&row.user_id)
            .fetch_optional(pool)
            .await
            .map_err(internal)?;
        if let Some(stored) = &stored {
            row.maker_notional_micro_usdc = stored.get("maker_notional_micro_usdc");
            row.maker_fills = stored.get("maker_fills");
            row.incentive_bps = stored.get::<i32, _>("incentive_bps") as i64;
            row.incentive_micro_usdc = stored.get("incentive_micro_usdc");
            row.already_paid = stored.get("paid");
        }
        if apply && !row.already_paid {
            if stored.is_none() {
                // Zero is recorded as paid straight away: there is nothing to move.
                sqlx::query(
                    "INSERT INTO orders.maker_incentives (incentive_date, user_id, maker_notional_micro_usdc, maker_fills, incentive_bps, incentive_micro_usdc, paid_at) \
                     VALUES ($1, $2, $3, $4, $5, $6::bigint, CASE WHEN $6::bigint = 0 THEN now() ELSE NULL END) ON CONFLICT (incentive_date, user_id) DO NOTHING",
                )
                .bind(date)
                .bind(&row.user_id)
                .bind(row.maker_notional_micro_usdc)
                .bind(row.maker_fills)
                .bind(row.incentive_bps as i32)
                .bind(row.incentive_micro_usdc)
                .execute(pool)
                .await
                .map_err(internal)?;
            }
            let paid = if row.incentive_micro_usdc > 0 {
                match post_transaction(
                    ledger,
                    format!("maker-incentive:{date}:{}", row.user_id),
                    "MAKER_INCENTIVE",
                    MAKER_INCENTIVE_EXPENSE_ACCOUNT,
                    &cash_account(&row.user_id),
                    row.incentive_micro_usdc,
                    &format!("maker incentive for {date}"),
                )
                .await
                {
                    Ok(()) => {
                        sqlx::query("UPDATE orders.maker_incentives SET paid_at = now() WHERE incentive_date = $1 AND user_id = $2 AND paid_at IS NULL")
                            .bind(date)
                            .bind(&row.user_id)
                            .execute(pool)
                            .await
                            .map_err(internal)?;
                        true
                    }
                    Err(status) => {
                        // Keep going: the plan row stays unpaid and is retried by the next run.
                        tracing::warn!(user_id = %row.user_id, %date, error = %status.message(), "maker incentive could not be paid");
                        row.error = Some(status.message().to_owned());
                        false
                    }
                }
            } else {
                true
            };
            row.paid_now = paid;
        }
        rows.push(row);
    }
    Ok(IncentiveReport { date, applied: apply, rows })
}

pub fn print_report(report: &IncentiveReport) {
    let usdc = |micro: i64| format!("{}.{:06}", micro / 1_000_000, micro % 1_000_000);
    println!("maker incentives for {} ({})", report.date, if report.applied { "APPLIED" } else { "dry run; pass --apply to pay" });
    println!("{:<28} {:>8} {:>18} {:>6} {:>16}  status", "maker", "fills", "notional USDC", "bps", "incentive USDC");
    for row in &report.rows {
        let status = if row.error.is_some() {
            "FAILED (will retry)"
        } else if row.already_paid {
            "already paid"
        } else if row.paid_now && row.incentive_micro_usdc == 0 {
            "recorded (zero)"
        } else if row.paid_now {
            "paid"
        } else {
            "would pay"
        };
        println!(
            "{:<28} {:>8} {:>18} {:>6} {:>16}  {status}",
            row.user_id,
            row.maker_fills,
            usdc(row.maker_notional_micro_usdc),
            row.incentive_bps,
            usdc(row.incentive_micro_usdc)
        );
    }
    println!("makers: {}   total incentive: {} USDC   paid in this run: {} USDC   failed: {}", report.rows.len(), usdc(report.total_incentive()), usdc(report.paid_now_total()), report.failed());
    for row in report.rows.iter().filter(|row| row.error.is_some()) {
        println!("  {}: {}", row.user_id, row.error.as_deref().unwrap_or_default());
    }
}

/// Pays yesterday (UTC) automatically. Checks every ten minutes, and only once every fill of
/// that day has been posted; re-running is harmless, so there is no "already ran" marker.
pub async fn run_autopay(pool: PgPool, ledger: LedgerClient<Channel>) {
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        let today = chrono::Utc::now().date_naive();
        let Some(date) = today.pred_opt() else { continue };
        let ready = match unposted_fills(&pool, date).await {
            Ok(0) => true,
            Ok(pending) => {
                tracing::info!(%date, pending, "maker incentives wait for the day's fills to post");
                false
            }
            Err(error) => {
                tracing::warn!(%date, error = %error.message(), "maker incentive readiness check failed");
                false
            }
        };
        if !ready {
            continue;
        }
        match pay_maker_incentives(&pool, &ledger, date, true).await {
            Ok(report) if report.rows.iter().any(|row| row.paid_now) || report.failed() > 0 => {
                tracing::info!(%date, makers = report.rows.len(), paid_micro_usdc = report.paid_now_total(), failed = report.failed(), "maker incentives run");
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%date, error = %error.message(), "maker incentive payout failed; will retry"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(value: &str) -> NaiveDate {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn date_defaults_to_yesterday_and_refuses_unfinished_days() {
        let today = day("2026-11-10");
        assert_eq!(resolve_date(None, today, false).unwrap(), day("2026-11-09"));
        assert_eq!(resolve_date(Some("yesterday"), today, false).unwrap(), day("2026-11-09"));
        assert_eq!(resolve_date(Some("--apply"), today, false).unwrap(), day("2026-11-09"), "a flag in the date slot means no date");
        assert_eq!(resolve_date(Some("2026-11-01"), today, false).unwrap(), day("2026-11-01"));
        assert!(resolve_date(Some("2026-11-10"), today, false).unwrap_err().contains("not over yet"));
        assert!(resolve_date(Some("2026-12-01"), today, false).is_err());
        assert_eq!(resolve_date(Some("2026-11-10"), today, true).unwrap(), today, "--force allows today");
        assert!(resolve_date(Some("10/11/2026"), today, false).unwrap_err().contains("YYYY-MM-DD"));
    }

    #[test]
    fn report_totals() {
        let row = |user: &str, incentive: i64, paid_now: bool, already_paid: bool| IncentiveRow {
            user_id: user.to_owned(),
            maker_notional_micro_usdc: incentive * 500,
            maker_fills: 1,
            incentive_bps: 20,
            incentive_micro_usdc: incentive,
            already_paid,
            paid_now,
            error: None,
        };
        let report = IncentiveReport { date: day("2026-11-09"), applied: true, rows: vec![row("a", 10_200, true, false), row("b", 11_000, false, true), row("c", 0, true, false)] };
        assert_eq!(report.total_incentive(), 21_200);
        assert_eq!(report.paid_now_total(), 10_200, "only what this run paid");
        assert_eq!(report.failed(), 0);
        let mut broken = report.clone();
        broken.rows[0].paid_now = false;
        broken.rows[0].error = Some("ledger unavailable".into());
        assert_eq!((broken.failed(), broken.paid_now_total()), (1, 0), "a failed maker is counted and not reported as paid");
    }
}
