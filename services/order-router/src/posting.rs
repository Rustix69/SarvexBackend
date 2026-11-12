//! Moving the money for a fill.
//!
//! Each fill has two legs (maker and taker), each priced in its own side's
//! terms. A leg is split, from the fills themselves, into the part that closes
//! the user's existing position and the part that opens a new one:
//!
//! - opening costs money into the market's escrow (from the order's hold, and
//!   from cash for any part the order did not reserve);
//! - closing is paid out of escrow: for a binary, 100 − the opening cost per
//!   contract (p for a sale at p); for a future, the existing closing payout.
//!
//! This keeps each binary market's escrow at exactly 1 USDC per open contract.
//! The amounts for a leg are planned once into `orders.fill_postings` before
//! any money moves, so a retry sends the same amounts under the same keys.

use crate::{commit_fill_hold, fill_hold_amount, internal, opening_fill_count, signed_position_delta};
use sarvex_contracts::sarvex::v1::{
    ledger_client::LedgerClient, Action, Contract, ContractKind, LedgerEntry, PostTransactionRequest,
};
use sarvex_me_client::{leg_price, BINARY_PAYOUT_TICKS};
use sqlx::{postgres::PgRow, PgPool, Row};
use std::time::Duration;
use tonic::{transport::Channel, Status};

const MICRO_PER_TICK: i64 = 10_000;

/// How much of a leg closes the user's position and how much opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub opening: i64,
    pub closing: i64,
}

/// Splits a leg of `signed_delta` contracts (YES/LONG positive) given the
/// user's net position just before it. Only what is actually held closes.
pub fn split_leg(position_before: i64, signed_delta: i64) -> Split {
    let count = signed_delta.saturating_abs();
    let closable = if signed_delta < 0 {
        position_before.max(0)
    } else if signed_delta > 0 {
        position_before.saturating_neg().max(0)
    } else {
        0
    };
    let closing = count.min(closable);
    Split {
        opening: count - closing,
        closing,
    }
}

/// Binary: what opening one contract costs, at a price in the leg's own terms.
/// Buying at p costs p; selling at p costs 100 − p (it buys the other side).
pub fn binary_open_cost_ticks(action: i32, own_price: i64) -> i64 {
    if action == Action::Buy as i32 {
        own_price
    } else {
        BINARY_PAYOUT_TICKS - own_price
    }
}

/// Binary: what closing one contract pays. A pair of opposite contracts is
/// worth 100, so it is 100 − the opening cost: p for a sale at p.
pub fn binary_close_proceeds_ticks(action: i32, own_price: i64) -> i64 {
    BINARY_PAYOUT_TICKS - binary_open_cost_ticks(action, own_price)
}

/// Paid to the user for the closing part of a leg.
pub fn closing_proceeds_micro(
    contract: &Contract,
    side: i32,
    action: i32,
    own_price: i64,
    closing: i64,
) -> Result<i64, Status> {
    if closing <= 0 {
        return Ok(0);
    }
    if contract.kind == ContractKind::Binary as i32 {
        return binary_close_proceeds_ticks(action, own_price)
            .checked_mul(closing)
            .and_then(|value| value.checked_mul(MICRO_PER_TICK))
            .ok_or_else(|| Status::failed_precondition("closing proceeds overflow"));
    }
    // Futures: the closing payout they already had.
    let is_long = signed_position_delta(side, action, 1) < 0;
    sarvex_domain::scalar_lock_micro(
        is_long,
        own_price,
        closing,
        contract.lower_bound_ticks,
        contract.upper_bound_ticks,
        contract.tick_value_micro,
    )
    .map_err(|error| Status::failed_precondition(error.to_string()))
}

/// The three amounts of a leg: opening cost from the hold (up to what is
/// left of it), the rest of the opening cost from cash, and closing proceeds.
pub fn plan_amounts(
    contract: &Contract,
    side: i32,
    action: i32,
    own_price: i64,
    split: Split,
    hold_available: i64,
) -> Result<(i64, i64, i64), Status> {
    let opening_cost = if split.opening > 0 {
        fill_hold_amount(contract, side, action, own_price, split.opening)?
    } else {
        0
    };
    let from_hold = opening_cost.min(hold_available.max(0));
    let proceeds = closing_proceeds_micro(contract, side, action, own_price, split.closing)?;
    Ok((from_hold, opening_cost - from_hold, proceeds))
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegPlan {
    pub fill_id: String,
    pub party: String,
    pub order_id: String,
    pub user_id: String,
    pub hold_id: Option<String>,
    pub position_before: i64,
    pub opening: i64,
    pub closing: i64,
    pub hold_commit: i64,
    pub cash_debit: i64,
    pub proceeds: i64,
    pub executed: bool,
}

const POSITION_SQL: &str = "SELECT COALESCE(SUM( \
    CASE WHEN maker_user_id = $1 THEN (CASE WHEN maker_side IN (2, 4) THEN -1 ELSE 1 END) * (CASE WHEN maker_action = 2 THEN -1 ELSE 1 END) * count ELSE 0 END \
  + CASE WHEN taker_user_id = $1 THEN (CASE WHEN taker_side IN (2, 4) THEN -1 ELSE 1 END) * (CASE WHEN taker_action = 2 THEN -1 ELSE 1 END) * count ELSE 0 END \
  ), 0)::BIGINT AS position FROM orders.fills \
  WHERE ticker = $2 AND global_seq < $3 AND (maker_user_id = $1 OR taker_user_id = $1)";

/// The user's exact net position in a market before a given fill, from the
/// fills themselves (position-svc lags; this does not).
pub async fn position_before(pool: &PgPool, user_id: &str, ticker: &str, global_seq: i64) -> Result<i64, Status> {
    sqlx::query(POSITION_SQL)
        .bind(user_id)
        .bind(ticker)
        .bind(global_seq)
        .fetch_one(pool)
        .await
        .map(|row| row.get("position"))
        .map_err(internal)
}

/// What is left of an order's hold for this leg: the ledger's remaining
/// amount, less what other planned-but-not-yet-executed legs will take.
async fn hold_available(pool: &PgPool, hold_id: Option<&str>, order_id: &str, fill_id: &str, party: &str) -> Result<i64, Status> {
    let Some(hold_id) = hold_id.filter(|value| !value.trim().is_empty()) else {
        return Ok(0);
    };
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT amount_micro_usdc - committed_micro_usdc - released_micro_usdc FROM ledger.holds WHERE hold_id = $1 AND status = 'ACTIVE'), 0)::BIGINT",
    )
    .bind(hold_id)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    let reserved: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(hold_commit_micro_usdc), 0)::BIGINT FROM orders.fill_postings WHERE order_id = $1 AND executed_at IS NULL AND NOT (fill_id = $2 AND party = $3)",
    )
    .bind(order_id)
    .bind(fill_id)
    .bind(party)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    Ok((remaining - reserved).max(0))
}

fn plan_from_row(row: &PgRow, hold_id: Option<String>) -> LegPlan {
    LegPlan {
        fill_id: row.get("fill_id"),
        party: row.get("party"),
        order_id: row.get("order_id"),
        user_id: row.get("user_id"),
        hold_id,
        position_before: row.get("position_before"),
        opening: row.get("opening_count"),
        closing: row.get("closing_count"),
        hold_commit: row.get("hold_commit_micro_usdc"),
        cash_debit: row.get("cash_debit_micro_usdc"),
        proceeds: row.get("proceeds_micro_usdc"),
        executed: row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("executed_at").is_some(),
    }
}

const PLAN_SELECT: &str = "SELECT fill_id, party, order_id, user_id, position_before, opening_count, closing_count, hold_commit_micro_usdc, cash_debit_micro_usdc, proceeds_micro_usdc, executed_at FROM orders.fill_postings WHERE fill_id = $1 AND party = $2";

/// One leg of a posting-outbox row, as columns of that row.
struct Leg {
    party: &'static str,
    order_id: String,
    user_id: String,
    hold_id: Option<String>,
    side: i32,
    action: i32,
}

fn legs(row: &PgRow) -> [Leg; 2] {
    [
        Leg {
            party: "maker",
            order_id: row.get("maker_order_id"),
            user_id: row.get("maker_user_id"),
            hold_id: row.get("maker_hold_id"),
            side: row.get("maker_side"),
            action: row.get("maker_action"),
        },
        Leg {
            party: "taker",
            order_id: row.get("taker_order_id"),
            user_id: row.get("taker_user_id"),
            hold_id: row.get("taker_hold_id"),
            side: row.get("taker_side"),
            action: row.get("taker_action"),
        },
    ]
}

/// Plans a leg once; later calls return the stored plan.
async fn plan_leg(pool: &PgPool, contract: &Contract, row: &PgRow, leg: &Leg, other: &Leg) -> Result<LegPlan, Status> {
    let fill_id: String = row.get("fill_id");
    if let Some(existing) = sqlx::query(PLAN_SELECT)
        .bind(&fill_id)
        .bind(leg.party)
        .fetch_optional(pool)
        .await
        .map_err(internal)?
    {
        return Ok(plan_from_row(&existing, leg.hold_id.clone()));
    }
    let ticker: String = row.get("ticker");
    let global_seq: i64 = row.get("global_seq");
    let count: i64 = row.get("count");
    let mut before = position_before(pool, &leg.user_id, &ticker, global_seq).await?;
    // A self-trade: the maker leg of this same fill comes first.
    if leg.party == "taker" && other.user_id == leg.user_id {
        before += signed_position_delta(other.side, other.action, count);
    }
    let split = split_leg(before, signed_position_delta(leg.side, leg.action, count));
    let own_price = leg_price(contract.kind, leg.side, row.get("price_ticks"));
    let available = hold_available(pool, leg.hold_id.as_deref(), &leg.order_id, &fill_id, leg.party).await?;
    let (hold_commit, cash_debit, proceeds) = plan_amounts(contract, leg.side, leg.action, own_price, split, available)?;
    sqlx::query(
        "INSERT INTO orders.fill_postings (fill_id, party, order_id, user_id, ticker, position_before, opening_count, closing_count, \
         hold_commit_micro_usdc, cash_debit_micro_usdc, proceeds_micro_usdc) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) \
         ON CONFLICT (fill_id, party) DO NOTHING",
    )
    .bind(&fill_id)
    .bind(leg.party)
    .bind(&leg.order_id)
    .bind(&leg.user_id)
    .bind(&ticker)
    .bind(before)
    .bind(split.opening)
    .bind(split.closing)
    .bind(hold_commit)
    .bind(cash_debit)
    .bind(proceeds)
    .execute(pool)
    .await
    .map_err(internal)?;
    let stored = sqlx::query(PLAN_SELECT)
        .bind(&fill_id)
        .bind(leg.party)
        .fetch_one(pool)
        .await
        .map_err(internal)?;
    Ok(plan_from_row(&stored, leg.hold_id.clone()))
}

pub(crate) async fn post_transaction(
    ledger: &LedgerClient<Channel>,
    key: String,
    reason: &str,
    debit: &str,
    credit: &str,
    amount: i64,
    memo: &str,
) -> Result<(), Status> {
    let mut client = ledger.clone();
    tokio::time::timeout(
        Duration::from_secs(3),
        client.post_transaction(PostTransactionRequest {
            idempotency_key: key,
            reason_code: reason.to_owned(),
            entries: vec![
                LedgerEntry {
                    account_code: debit.to_owned(),
                    direction: "DR".to_owned(),
                    amount_micro_usdc: amount,
                    memo: memo.to_owned(),
                },
                LedgerEntry {
                    account_code: credit.to_owned(),
                    direction: "CR".to_owned(),
                    amount_micro_usdc: amount,
                    memo: memo.to_owned(),
                },
            ],
            metadata: None,
        }),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("ledger posting timed out"))?
    .map_err(internal)?;
    Ok(())
}

pub fn escrow_account(ticker: &str) -> String {
    format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}")
}

pub(crate) fn cash_account(user_id: &str) -> String {
    format!("LIAB:USER:{user_id}:CASH")
}

/// Pays a leg's closing proceeds out of escrow (key `fill:{id}:{party}:close`,
/// shared with the backfill so nothing is ever paid twice).
pub async fn pay_proceeds(ledger: &LedgerClient<Channel>, fill_id: &str, party: &str, user_id: &str, ticker: &str, amount: i64) -> Result<(), Status> {
    post_transaction(
        ledger,
        format!("fill:{fill_id}:{party}:close"),
        "FILL_CLOSE",
        &escrow_account(ticker),
        &cash_account(user_id),
        amount,
        "closing proceeds",
    )
    .await
}

/// Posts one fill: plans both legs, then moves money in an order that never
/// draws on escrow before this fill's own payments are in.
pub async fn post_fill(pool: &PgPool, ledger: &LedgerClient<Channel>, contract: &Contract, row: &PgRow) -> Result<(), Status> {
    let fill_id: String = row.get("fill_id");
    let ticker: String = row.get("ticker");
    let destination = escrow_account(&ticker);
    let [maker, taker] = legs(row);
    let mut plans = vec![plan_leg(pool, contract, row, &maker, &taker).await?];
    if taker.order_id != maker.order_id {
        plans.push(plan_leg(pool, contract, row, &taker, &maker).await?);
    }
    // Money in first: opening costs from holds, then from cash.
    for plan in plans.iter().filter(|plan| !plan.executed) {
        if plan.hold_commit > 0 {
            let hold_id = plan
                .hold_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Status::failed_precondition("opening fill is missing its order hold"))?;
            commit_fill_hold(ledger, &fill_id, &plan.party, hold_id, plan.hold_commit, &destination).await?;
        }
        if plan.cash_debit > 0 {
            tracing::warn!(fill_id, party = %plan.party, user_id = %plan.user_id, amount = plan.cash_debit, "fill opened more than its order reserved; taking the shortfall from cash");
            post_transaction(
                ledger,
                format!("fill:{fill_id}:{}:open-cash", plan.party),
                "FILL_OPEN_UNRESERVED",
                &cash_account(&plan.user_id),
                &destination,
                plan.cash_debit,
                "opening cost not covered by the order hold",
            )
            .await?;
        }
    }
    // Then money out: closing proceeds.
    for plan in plans.iter().filter(|plan| !plan.executed) {
        if plan.proceeds > 0 {
            pay_proceeds(ledger, &fill_id, &plan.party, &plan.user_id, &ticker, plan.proceeds).await?;
        }
    }
    sqlx::query("UPDATE orders.fill_postings SET executed_at = now() WHERE fill_id = $1 AND executed_at IS NULL")
        .bind(&fill_id)
        .execute(pool)
        .await
        .map_err(internal)?;
    Ok(())
}

// ---- fees ------------------------------------------------------------------------

/// Records and charges the fees of one fill. Called after the fill's money has moved.
///
/// Every leg gets a row in `orders.fill_fees`, including a zero fee, so the fee history is
/// complete from day one. The ledger itself cannot hold a zero-amount entry, so a zero fee is
/// journalled and nothing is posted; a non-zero fee is committed from the order's hold when
/// the hold has room (the router reserves the worst-case fee there) and otherwise taken from
/// cash, to `REVENUE:TRADING_FEES`. The split is stored before money moves and reused on
/// retry, and each ledger call has its own idempotency key.
pub async fn settle_fill_fees(pool: &PgPool, ledger: &LedgerClient<Channel>, contract: &Contract, row: &PgRow) -> Result<(), Status> {
    let fill_id: String = row.get("fill_id");
    let ticker: String = row.get("ticker");
    let schedule = sarvex_domain::fees::FeeSchedule::current();
    let is_binary = contract.kind == ContractKind::Binary as i32;
    let price: i64 = row.get("price_ticks");
    let count: i64 = row.get("count");
    let [maker, taker] = legs(row);
    let same_order = maker.order_id == taker.order_id;
    for (leg, bps) in [(taker, schedule.taker_fee_bps), (maker, schedule.maker_fee_bps)] {
        if same_order && leg.party == "maker" {
            continue;
        }
        // What this leg is charged on: the price of the side it trades. For a binary leg that
        // is its opening cost plus its closing proceeds, from the split posting already stored.
        let basis = if is_binary {
            let split = sqlx::query("SELECT opening_count, closing_count FROM orders.fill_postings WHERE fill_id = $1 AND party = $2")
                .bind(&fill_id)
                .bind(leg.party)
                .fetch_optional(pool)
                .await
                .map_err(internal)?;
            // A margined fill has no posting plan; it is treated as opening.
            let (opening, closing) = split.map(|r| (r.get::<i64, _>("opening_count"), r.get::<i64, _>("closing_count"))).unwrap_or((count, 0));
            sarvex_domain::fees::binary_leg_basis_micro(leg.action == Action::Buy as i32, leg_price(contract.kind, leg.side, price), opening, closing)
        } else {
            sarvex_domain::fees::trade_notional_micro(false, price, count, contract.tick_value_micro)
        };
        let plan = plan_fee(pool, &fill_id, &ticker, &leg, basis, bps, sarvex_domain::fees::fee_micro(basis, bps)).await?;
        // Keep the fill row in step with what is actually charged.
        let column = if leg.party == "taker" { "taker_fee_micro_usdc" } else { "maker_fee_micro_usdc" };
        sqlx::query(&format!("UPDATE orders.fills SET {column} = $2 WHERE fill_id = $1 AND {column} IS DISTINCT FROM $2"))
            .bind(&fill_id)
            .bind(plan.fee)
            .execute(pool)
            .await
            .map_err(internal)?;
        if plan.executed {
            continue;
        }
        if plan.from_hold > 0 {
            let hold_id = leg
                .hold_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Status::failed_precondition("fee planned from a hold the order does not have"))?;
            let mut client = ledger.clone();
            tokio::time::timeout(
                Duration::from_secs(3),
                client.commit_hold(sarvex_contracts::sarvex::v1::CommitHoldRequest {
                    idempotency_key: format!("fill:{fill_id}:{}:fee", leg.party),
                    hold_id: hold_id.to_owned(),
                    commit_amount_micro_usdc: plan.from_hold,
                    release_amount_micro_usdc: 0,
                    destination_account_code: sarvex_domain::fees::FEE_REVENUE_ACCOUNT.to_owned(),
                    reason_code: "FILL_FEE".to_owned(),
                    additional_entries: Vec::new(),
                }),
            )
            .await
            .map_err(|_| Status::deadline_exceeded("ledger fee posting timed out"))?
            .map_err(internal)?;
        }
        if plan.from_cash > 0 {
            post_transaction(
                ledger,
                format!("fill:{fill_id}:{}:fee-cash", leg.party),
                "FILL_FEE",
                &cash_account(&leg.user_id),
                sarvex_domain::fees::FEE_REVENUE_ACCOUNT,
                plan.from_cash,
                "trading fee",
            )
            .await?;
        }
        sqlx::query("UPDATE orders.fill_fees SET executed_at = now() WHERE fill_id = $1 AND party = $2 AND executed_at IS NULL")
            .bind(&fill_id)
            .bind(leg.party)
            .execute(pool)
            .await
            .map_err(internal)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
struct FeePlan {
    fee: i64,
    from_hold: i64,
    from_cash: i64,
    executed: bool,
}

/// Plans a leg's fee once; later calls return the stored plan. A zero fee is stored as
/// already executed, because there is nothing to move.
async fn plan_fee(pool: &PgPool, fill_id: &str, ticker: &str, leg: &Leg, notional: i64, bps: i64, fee: i64) -> Result<FeePlan, Status> {
    let fee = fee.max(0);
    let stored = |row: PgRow| FeePlan {
        fee: row.get("fee_micro_usdc"),
        from_hold: row.get("from_hold_micro_usdc"),
        from_cash: row.get("from_cash_micro_usdc"),
        executed: row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("executed_at").is_some(),
    };
    let existing = sqlx::query("SELECT fee_micro_usdc, from_hold_micro_usdc, from_cash_micro_usdc, executed_at FROM orders.fill_fees WHERE fill_id = $1 AND party = $2")
        .bind(fill_id)
        .bind(leg.party)
        .fetch_optional(pool)
        .await
        .map_err(internal)?;
    if let Some(row) = existing {
        return Ok(stored(row));
    }
    let hold_free = if fee > 0 {
        let free = hold_available(pool, leg.hold_id.as_deref(), &leg.order_id, fill_id, leg.party).await?;
        // Fees of the order's other fills that are planned from the hold but not yet posted.
        let pending: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(from_hold_micro_usdc), 0)::BIGINT FROM orders.fill_fees WHERE order_id = $1 AND executed_at IS NULL")
            .bind(&leg.order_id)
            .fetch_one(pool)
            .await
            .map_err(internal)?;
        (free - pending).max(0)
    } else {
        0
    };
    let (from_hold, from_cash) = sarvex_domain::fees::split_fee(fee, hold_free);
    let row = sqlx::query(
        "INSERT INTO orders.fill_fees (fill_id, party, order_id, user_id, ticker, notional_micro_usdc, fee_bps, fee_micro_usdc, from_hold_micro_usdc, from_cash_micro_usdc, executed_at) \
         VALUES ($1,$2,$3,$4,$5,$6::bigint,$7::integer,$8::bigint,$9::bigint,$10::bigint, CASE WHEN $8::bigint = 0 THEN now() ELSE NULL END) \
         ON CONFLICT (fill_id, party) DO UPDATE SET fill_id = EXCLUDED.fill_id \
         RETURNING fee_micro_usdc, from_hold_micro_usdc, from_cash_micro_usdc, executed_at",
    )
    .bind(fill_id)
    .bind(leg.party)
    .bind(&leg.order_id)
    .bind(&leg.user_id)
    .bind(ticker)
    .bind(notional)
    .bind(bps as i32)
    .bind(fee)
    .bind(from_hold)
    .bind(from_cash)
    .fetch_one(pool)
    .await
    .map_err(internal)?;
    Ok(stored(row))
}

// ---- repair of past fills ----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Owed {
    pub fill_id: String,
    pub party: String,
    pub user_id: String,
    pub ticker: String,
    pub closing: i64,
    pub proceeds: i64,
    /// Opening contracts the old order-time split charged for, minus the true
    /// opening count: positive was overcharged, negative undercharged.
    pub opening_diff: i64,
    /// `opening_diff` in money: positive is owed to the user, negative is owed
    /// by them. Never posted by the backfill; for ops review.
    pub opening_diff_micro: i64,
    pub status: &'static str,
}

#[derive(Debug, Default)]
pub struct BackfillReport {
    pub owed: Vec<Owed>,
    pub paid: i64,
    pub paid_micro_usdc: i64,
}

/// Finds binary fill legs posted before close proceeds existed that closed a
/// position but were never paid, and legs whose old order-time split disagrees
/// with the fills (charged for opening what in fact closed, or the reverse).
/// With `apply`, pays the closing proceeds of legs whose split was right and
/// whose market has not settled (escrow still holds the money). Everything
/// else is only listed.
pub async fn backfill_close_proceeds(pool: &PgPool, ledger: &LedgerClient<Channel>, apply: bool, exclude: &[String]) -> Result<BackfillReport, Status> {
    let rows = sqlx::query(
        "SELECT f.fill_id, f.ticker, f.global_seq, f.count, f.price_ticks, f.maker_order_id, f.taker_order_id, f.maker_user_id, f.taker_user_id, \
         f.maker_side, f.maker_action, f.taker_side, f.taker_action, om.opening_qty_reserved AS maker_opening_qty, om.closing_qty_reserved AS maker_closing_qty, \
         ot.opening_qty_reserved AS taker_opening_qty, ot.closing_qty_reserved AS taker_closing_qty, \
         (c.state = 'SETTLED'::refdata.contract_state OR EXISTS (SELECT 1 FROM settlement.settlements s WHERE s.ticker = f.ticker AND s.status = 'COMPLETED')) AS settled \
         FROM orders.fills f \
         JOIN orders.fill_posting_outbox o ON o.fill_id = f.fill_id AND o.status = 'POSTED' \
         JOIN refdata.contracts c ON c.ticker = f.ticker AND c.kind = 'BINARY'::refdata.contract_kind \
         JOIN orders.orders om ON om.order_id = f.maker_order_id \
         JOIN orders.orders ot ON ot.order_id = f.taker_order_id \
         WHERE NOT EXISTS (SELECT 1 FROM orders.fill_postings p WHERE p.fill_id = f.fill_id) \
         ORDER BY f.global_seq",
    )
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let mut report = BackfillReport::default();
    for row in &rows {
        let fill_id: String = row.get("fill_id");
        let ticker: String = row.get("ticker");
        let global_seq: i64 = row.get("global_seq");
        let count: i64 = row.get("count");
        let settled: bool = row.get("settled");
        let [maker, taker] = legs_basic(row);
        for (leg, other, opening_reserved, closing_reserved) in [
            (&maker, &taker, row.get::<i64, _>("maker_opening_qty"), row.get::<i64, _>("maker_closing_qty")),
            (&taker, &maker, row.get::<i64, _>("taker_opening_qty"), row.get::<i64, _>("taker_closing_qty")),
        ] {
            if leg.party == "taker" && leg.order_id == other.order_id {
                continue;
            }
            let mut before = position_before(pool, &leg.user_id, &ticker, global_seq).await?;
            if leg.party == "taker" && other.user_id == leg.user_id {
                before += signed_position_delta(other.side, other.action, count);
            }
            let split = split_leg(before, signed_position_delta(leg.side, leg.action, count));
            let legacy_opening = opening_fill_count(pool, &leg.order_id, opening_reserved, closing_reserved, global_seq, count).await?;
            let opening_diff = legacy_opening - split.opening;
            if split.closing == 0 && opening_diff == 0 {
                continue;
            }
            if split.closing > 0 {
                let key = format!("fill:{fill_id}:{}:close", leg.party);
                let already: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM ledger.transactions WHERE idempotency_key = $1)")
                    .bind(&key)
                    .fetch_one(pool)
                    .await
                    .map_err(internal)?;
                if already {
                    continue;
                }
            }
            let own_price = leg_price(ContractKind::Binary as i32, leg.side, row.get("price_ticks"));
            let proceeds = split.closing * binary_close_proceeds_ticks(leg.action, own_price) * MICRO_PER_TICK;
            let opening_diff_micro = opening_diff * binary_open_cost_ticks(leg.action, own_price) * MICRO_PER_TICK;
            let status = if opening_diff != 0 {
                "REVIEW_SPLIT"
            } else if settled {
                "OWED_SETTLED"
            } else {
                "OWED_OPEN"
            };
            let mut owed = Owed {
                fill_id: fill_id.clone(),
                party: leg.party.to_owned(),
                user_id: leg.user_id.clone(),
                ticker: ticker.clone(),
                closing: split.closing,
                proceeds,
                opening_diff,
                opening_diff_micro,
                status,
            };
            if status == "OWED_OPEN" && exclude.iter().any(|t| t == &ticker) {
                owed.status = "EXCLUDED";
            } else if apply && status == "OWED_OPEN" {
                match pay_proceeds(ledger, &fill_id, leg.party, &leg.user_id, &ticker, proceeds).await {
                    Ok(()) => {
                        owed.status = "PAID";
                        report.paid += 1;
                        report.paid_micro_usdc += proceeds;
                    }
                    // Escrow cannot cover it: leave the leg owed and carry on.
                    Err(error) if error.message().contains("insufficient funds") => owed.status = "BLOCKED",
                    Err(error) => return Err(error),
                }
            }
            report.owed.push(owed);
        }
    }
    Ok(report)
}

struct BasicLeg {
    party: &'static str,
    order_id: String,
    user_id: String,
    side: i32,
    action: i32,
}

fn legs_basic(row: &PgRow) -> [BasicLeg; 2] {
    [
        BasicLeg {
            party: "maker",
            order_id: row.get("maker_order_id"),
            user_id: row.get("maker_user_id"),
            side: row.get("maker_side"),
            action: row.get("maker_action"),
        },
        BasicLeg {
            party: "taker",
            order_id: row.get("taker_order_id"),
            user_id: row.get("taker_user_id"),
            side: row.get("taker_side"),
            action: row.get("taker_action"),
        },
    ]
}

/// Prints the backfill report as tab-separated rows and totals.
pub fn print_report(report: &BackfillReport, apply: bool) {
    println!("fill_id\tparty\tuser_id\tticker\tclosing\tproceeds_usdc\topening_diff\topening_diff_usdc\tstatus");
    for owed in &report.owed {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{:.2}\t{}\t{:+.2}\t{}",
            owed.fill_id,
            owed.party,
            owed.user_id,
            owed.ticker,
            owed.closing,
            owed.proceeds as f64 / 1_000_000.0,
            owed.opening_diff,
            owed.opening_diff_micro as f64 / 1_000_000.0,
            owed.status
        );
    }
    let usdc = |micro: i64| micro as f64 / 1_000_000.0;
    for status in ["OWED_OPEN", "PAID", "BLOCKED", "EXCLUDED", "OWED_SETTLED", "REVIEW_SPLIT"] {
        let rows: Vec<&Owed> = report.owed.iter().filter(|owed| owed.status == status).collect();
        let proceeds: i64 = rows.iter().map(|owed| owed.proceeds).sum();
        let diff: i64 = rows.iter().map(|owed| owed.opening_diff_micro).sum();
        println!("# {status}: {} legs, {:.2} USDC proceeds, {:+.2} USDC opening correction", rows.len(), usdc(proceeds), usdc(diff));
    }
    let review: i64 = report.owed.iter().filter(|owed| owed.status != "PAID").map(|owed| owed.proceeds + owed.opening_diff_micro).sum();
    println!("# still owed to users (net, unpaid rows): {:+.2} USDC", usdc(review));
    if !apply {
        println!("# dry run: nothing was paid; run with --apply to pay OWED_OPEN legs");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sarvex_contracts::sarvex::v1::Side;

    fn binary() -> Contract {
        Contract {
            kind: ContractKind::Binary as i32,
            min_price_ticks: 1,
            max_price_ticks: 99,
            ..Default::default()
        }
    }

    #[test]
    fn only_what_is_held_closes() {
        assert_eq!(split_leg(10, -15), Split { opening: 5, closing: 10 });
        assert_eq!(split_leg(10, -4), Split { opening: 0, closing: 4 });
        assert_eq!(split_leg(10, 5), Split { opening: 5, closing: 0 });
        assert_eq!(split_leg(-13, 13), Split { opening: 0, closing: 13 });
        assert_eq!(split_leg(0, -3), Split { opening: 3, closing: 0 });
        assert_eq!(split_leg(-2, -3), Split { opening: 3, closing: 0 });
    }

    #[test]
    fn closing_pays_100_minus_the_opening_cost() {
        let buy = Action::Buy as i32;
        let sell = Action::Sell as i32;
        // Sell what you hold at p: receive p.
        assert_eq!(binary_close_proceeds_ticks(sell, 30), 30);
        // Buy NO at 40 while holding YES: that sells YES at 60.
        assert_eq!(binary_close_proceeds_ticks(buy, 40), 60);
        assert_eq!(binary_open_cost_ticks(buy, 40), 40);
        assert_eq!(binary_open_cost_ticks(sell, 30), 70);
    }

    #[test]
    fn bobs_sale_from_the_plan_is_paid() {
        let contract = binary();
        let no = Side::No as i32;
        let sell = Action::Sell as i32;
        // 5 NO sold at 40 while holding 13 NO, then 8 at 30.
        let first = split_leg(-13, signed_position_delta(no, sell, 5));
        assert_eq!(plan_amounts(&contract, no, sell, 40, first, 0).unwrap(), (0, 0, 2_000_000));
        let second = split_leg(-8, signed_position_delta(no, sell, 8));
        assert_eq!(plan_amounts(&contract, no, sell, 30, second, 0).unwrap(), (0, 0, 2_400_000));
    }

    #[test]
    fn opening_beyond_the_hold_is_taken_from_cash() {
        let contract = binary();
        let yes = Side::Yes as i32;
        let sell = Action::Sell as i32;
        // Sell 15 YES at 60 holding 10: 10 close (6.00), 5 open costing 5 × 40.
        let split = split_leg(10, signed_position_delta(yes, sell, 15));
        assert_eq!(plan_amounts(&contract, yes, sell, 60, split, 2_000_000).unwrap(), (2_000_000, 0, 6_000_000));
        // The order reserved nothing for opening: the 2.00 comes from cash.
        assert_eq!(plan_amounts(&contract, yes, sell, 60, split, 0).unwrap(), (0, 2_000_000, 6_000_000));
        assert_eq!(plan_amounts(&contract, yes, sell, 60, split, 500_000).unwrap(), (500_000, 1_500_000, 6_000_000));
    }

    /// Escrow per market must equal 100 per open contract after any sequence
    /// of fills. Replays random fills between four traders and checks it.
    #[test]
    fn escrow_always_equals_one_dollar_per_open_contract() {
        let contract = binary();
        let mut seed: u64 = 42;
        let mut next = move |modulo: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % modulo
        };
        let mut positions = [0_i64; 4];
        let mut escrow: i64 = 0;
        for _ in 0..5000 {
            let a = next(4) as usize;
            let mut b = next(4) as usize;
            if a == b {
                b = (b + 1) % 4;
            }
            let count = 1 + next(20) as i64;
            let yes_price = 1 + next(99) as i64;
            // a buys YES from b, in some mix of YES/NO terms.
            let (a_side, a_action) = if next(2) == 0 { (Side::Yes as i32, Action::Buy as i32) } else { (Side::No as i32, Action::Sell as i32) };
            let (b_side, b_action) = if next(2) == 0 { (Side::Yes as i32, Action::Sell as i32) } else { (Side::No as i32, Action::Buy as i32) };
            for (who, side, action) in [(a, a_side, a_action), (b, b_side, b_action)] {
                let delta = signed_position_delta(side, action, count);
                let split = split_leg(positions[who], delta);
                let own = leg_price(contract.kind, side, yes_price);
                let (hold, cash, proceeds) = plan_amounts(&contract, side, action, own, split, i64::MAX).unwrap();
                escrow += hold + cash - proceeds;
                positions[who] += delta;
            }
            let open_contracts: i64 = positions.iter().filter(|p| **p > 0).sum();
            assert_eq!(escrow, open_contracts * 100 * MICRO_PER_TICK, "escrow drifted");
            assert!(escrow >= 0);
        }
    }
}
