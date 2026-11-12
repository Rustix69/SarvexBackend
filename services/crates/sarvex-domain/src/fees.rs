//! The exchange fee schedule. This file is the single place fees are defined.
//!
//! To change the taker fee, edit `TAKER_FEE_BPS` (basis points: 50 = 0.50%) and redeploy
//! `order-router` and `gw-rest`. The same names work as environment variables for an
//! emergency change without a build.

/// Flat taker fee in basis points of traded notional. 0 at launch.
pub const TAKER_FEE_BPS: i64 = 0;
/// Makers do not pay a fee.
pub const MAKER_FEE_BPS: i64 = 0;
/// Incentive paid to makers, in basis points of their maker notional, by the daily job.
pub const MAKER_INCENTIVE_BPS: i64 = 0;

/// Upper bound accepted from configuration (10%). Anything larger is a typo.
pub const MAX_FEE_BPS: i64 = 1_000;
/// Micro-USDC per tick for a binary contract (1 tick = 1 cent of a 1 USDC payout).
pub const BINARY_MICRO_PER_TICK: i64 = 10_000;
/// Ledger account that receives trading fees.
pub const FEE_REVENUE_ACCOUNT: &str = "REVENUE:TRADING_FEES";
/// Ledger account the maker incentive is paid from.
pub const MAKER_INCENTIVE_EXPENSE_ACCOUNT: &str = "EXPENSE:MAKER_INCENTIVES";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeSchedule {
    pub taker_fee_bps: i64,
    pub maker_fee_bps: i64,
    pub maker_incentive_bps: i64,
}

impl FeeSchedule {
    /// The schedule in force: the constants above, each overridable by an env var of the same name.
    pub fn current() -> Self {
        Self {
            taker_fee_bps: env_bps("TAKER_FEE_BPS", TAKER_FEE_BPS),
            maker_fee_bps: env_bps("MAKER_FEE_BPS", MAKER_FEE_BPS),
            maker_incentive_bps: env_bps("MAKER_INCENTIVE_BPS", MAKER_INCENTIVE_BPS),
        }
    }

    pub const fn from_constants() -> Self {
        Self { taker_fee_bps: TAKER_FEE_BPS, maker_fee_bps: MAKER_FEE_BPS, maker_incentive_bps: MAKER_INCENTIVE_BPS }
    }

    /// Fee the taker pays on a fill of `notional_micro`.
    pub fn taker_fee_micro(&self, notional_micro: i64) -> i64 {
        fee_micro(notional_micro, self.taker_fee_bps)
    }

    /// Fee the maker pays (zero under the launch schedule).
    pub fn maker_fee_micro(&self, notional_micro: i64) -> i64 {
        fee_micro(notional_micro, self.maker_fee_bps)
    }

    /// Incentive owed to a maker for `maker_notional_micro` of volume. Rounded down: never over-pay.
    pub fn maker_incentive_micro(&self, maker_notional_micro: i64) -> i64 {
        if maker_notional_micro <= 0 || self.maker_incentive_bps <= 0 {
            return 0;
        }
        ((maker_notional_micro as i128 * self.maker_incentive_bps as i128) / 10_000) as i64
    }
}

fn env_bps(name: &str, default: i64) -> i64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(default).clamp(0, MAX_FEE_BPS)
}

/// `notional × bps / 10_000`, rounded up to the micro so the exchange never under-collects.
pub fn fee_micro(notional_micro: i64, bps: i64) -> i64 {
    if notional_micro <= 0 || bps <= 0 {
        return 0;
    }
    let numerator = notional_micro as i128 * bps as i128;
    ((numerator + 9_999) / 10_000) as i64
}

/// Payout of one binary contract, in ticks.
pub const BINARY_PAYOUT_TICKS: i64 = 100;

/// Notional of a futures fill, or of a binary fill priced on one side:
/// `price_ticks × per-tick value × count`. For binary legs use [`binary_leg_basis_micro`],
/// which knows whether the leg opens or closes.
pub fn trade_notional_micro(is_binary: bool, own_price_ticks: i64, count: i64, tick_value_micro: i64) -> i64 {
    if own_price_ticks <= 0 || count <= 0 {
        return 0;
    }
    let per_tick = if is_binary { BINARY_MICRO_PER_TICK } else { tick_value_micro.max(0) };
    (own_price_ticks as i128 * count as i128 * per_tick as i128).min(i64::MAX as i128) as i64
}

/// What a binary leg's fee is charged on: the price of the side that leg actually trades.
///
/// A leg either opens contracts or closes ones it holds. Opening by buying at `p` pays `p`;
/// opening by selling at `p` is buying the other outcome and pays `100 − p`. Closing is the
/// mirror: selling what you hold at `p` receives `p`, buying back at `p` receives `100 − p`.
/// So the basis is the cash this leg pays to open plus the cash it receives to close:
///
/// * buy YES at 51 → 51¢ per contract
/// * buy NO at 49 (booked as a sale of YES at 51) → 49¢ per contract
/// * sell YES you hold at 55 → 55¢ per contract
/// * sell NO you hold at 45 (booked as a purchase of YES at 55) → 45¢ per contract
///
/// `own_price_ticks` is the fill price in the leg's own outcome terms (the YES-book price for
/// a YES leg), `opening` and `closing` the contracts of each kind in this fill.
pub fn binary_leg_basis_micro(is_buy: bool, own_price_ticks: i64, opening: i64, closing: i64) -> i64 {
    if own_price_ticks <= 0 || own_price_ticks >= BINARY_PAYOUT_TICKS {
        return 0;
    }
    let open_cost = if is_buy { own_price_ticks } else { BINARY_PAYOUT_TICKS - own_price_ticks };
    let close_proceeds = BINARY_PAYOUT_TICKS - open_cost;
    let ticks = open_cost as i128 * opening.max(0) as i128 + close_proceeds as i128 * closing.max(0) as i128;
    (ticks * BINARY_MICRO_PER_TICK as i128).min(i64::MAX as i128) as i64
}

/// Fee to reserve in a binary order's hold: the fee on the opening cost the hold already
/// covers. The hold is sized at the limit price, the worst case, so the reserve is too.
pub fn binary_fee_reserve_micro(schedule: &FeeSchedule, opening_cost_micro: i64) -> i64 {
    schedule.taker_fee_micro(opening_cost_micro)
}

/// Fee to reserve in a **futures** order's hold: the most the order could be charged if all of
/// it fills as taker. A buy fills at or below its limit, so the limit bounds the notional; a
/// sell fills at or above its limit, so the contract's maximum price does. (Binary orders use
/// [`binary_fee_reserve_micro`].)
pub fn order_fee_reserve_micro(
    schedule: &FeeSchedule,
    is_binary: bool,
    is_buy: bool,
    price_ticks: i64,
    max_price_ticks: i64,
    count: i64,
    tick_value_micro: i64,
) -> i64 {
    if schedule.taker_fee_bps <= 0 {
        return 0;
    }
    let worst_price = if is_buy { price_ticks } else { max_price_ticks.max(price_ticks) };
    schedule.taker_fee_micro(trade_notional_micro(is_binary, worst_price, count, tick_value_micro))
}

/// Splits a fee between what is free in the order's hold and cash: `(from_hold, from_cash)`.
pub fn split_fee(fee_micro: i64, hold_free_micro: i64) -> (i64, i64) {
    let fee = fee_micro.max(0);
    let from_hold = fee.min(hold_free_micro.max(0));
    (from_hold, fee - from_hold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_side_pays_on_the_price_it_trades() {
        // Buy 10 YES at 51: 5.10 USDC.
        assert_eq!(binary_leg_basis_micro(true, 51, 10, 0), 5_100_000);
        // Buy 10 NO at 49, booked as a sale of YES at 51 that opens: 4.90 USDC, not 5.10.
        assert_eq!(binary_leg_basis_micro(false, 51, 10, 0), 4_900_000);
        // Sell 10 YES you hold at 55: 5.50 USDC received.
        assert_eq!(binary_leg_basis_micro(false, 55, 0, 10), 5_500_000);
        // Sell 10 NO you hold at 45, booked as a purchase of YES at 55 that closes: 4.50 USDC.
        assert_eq!(binary_leg_basis_micro(true, 55, 0, 10), 4_500_000);
        // A fill that closes 4 and opens 6 is charged on each part at its own price.
        assert_eq!(binary_leg_basis_micro(false, 51, 6, 4), (6 * 49 + 4 * 51) * 10_000);
        // The two sides of one fill always add up to the 1 USDC payout per contract.
        assert_eq!(binary_leg_basis_micro(true, 51, 10, 0) + binary_leg_basis_micro(false, 51, 10, 0), 10_000_000);
        assert_eq!(binary_leg_basis_micro(true, 0, 10, 0), 0);
        assert_eq!(binary_leg_basis_micro(true, 100, 10, 0), 0);

        let half = FeeSchedule { taker_fee_bps: 50, maker_fee_bps: 0, maker_incentive_bps: 0 };
        assert_eq!(half.taker_fee_micro(binary_leg_basis_micro(false, 51, 10, 0)), 24_500, "the NO buyer pays on 49c");
        assert_eq!(half.taker_fee_micro(binary_leg_basis_micro(true, 51, 10, 0)), 25_500, "the YES buyer pays on 51c");
    }

    #[test]
    fn fee_reserve_covers_the_worst_fill() {
        let zero = FeeSchedule::from_constants();
        let half = FeeSchedule { taker_fee_bps: 50, maker_fee_bps: 0, maker_incentive_bps: 0 };
        // Binary: the reserve is the fee on the opening cost the hold covers.
        assert_eq!(binary_fee_reserve_micro(&zero, 5_100_000), 0, "no reserve while the fee is zero");
        assert_eq!(binary_fee_reserve_micro(&half, 5_100_000), 25_500);
        assert_eq!(binary_fee_reserve_micro(&half, 4_900_000), 24_500);
        // A buy limit at 51 can only fill at 51 or better, so it never costs more than the reserve.
        for fill_price in [1, 30, 51] {
            assert!(half.taker_fee_micro(binary_leg_basis_micro(true, fill_price, 10, 0)) <= 25_500);
        }
        // A NO buyer at 49 (sale of YES at 51) fills at a YES price of 51 or higher, i.e. pays 49 or less.
        for fill_price in [51, 75, 99] {
            assert!(half.taker_fee_micro(binary_leg_basis_micro(false, fill_price, 10, 0)) <= 24_500);
        }
        // Futures keep the notional rule and the contract's tick value.
        assert_eq!(order_fee_reserve_micro(&zero, false, true, 430, 2_000, 2, 10_000), 0);
        assert_eq!(order_fee_reserve_micro(&half, false, true, 430, 2_000, 2, 10_000), 43_000);
        assert_eq!(order_fee_reserve_micro(&half, false, false, 430, 2_000, 2, 10_000), 200_000, "a short can fill up to the maximum price");
    }

    #[test]
    fn fee_split_prefers_the_hold() {
        assert_eq!(split_fee(25_500, 100_000), (25_500, 0));
        assert_eq!(split_fee(25_500, 10_000), (10_000, 15_500));
        assert_eq!(split_fee(25_500, 0), (0, 25_500));
        assert_eq!(split_fee(25_500, -5), (0, 25_500));
        assert_eq!(split_fee(0, 100_000), (0, 0), "a zero fee moves nothing");
        assert_eq!(split_fee(-1, 100_000), (0, 0));
    }

    #[test]
    fn launch_schedule_charges_nothing() {
        let s = FeeSchedule::from_constants();
        assert_eq!(s.taker_fee_bps, 0);
        assert_eq!(s.taker_fee_micro(5_100_000), 0);
        assert_eq!(s.maker_fee_micro(5_100_000), 0);
    }

    #[test]
    fn half_percent_taker_fee() {
        let s = FeeSchedule { taker_fee_bps: 50, maker_fee_bps: 0, maker_incentive_bps: 20 };
        // 10 YES at 51c = 5.10 USDC notional → 0.0255 USDC fee.
        let notional = trade_notional_micro(true, 51, 10, 0);
        assert_eq!(notional, 5_100_000);
        assert_eq!(s.taker_fee_micro(notional), 25_500);
        assert_eq!(s.maker_fee_micro(notional), 0);
        // Incentive: 0.20% of maker volume, rounded down.
        assert_eq!(s.maker_incentive_micro(notional), 10_200);
        assert_eq!(s.maker_incentive_micro(49), 0);
    }

    #[test]
    fn fee_rounds_up_and_never_goes_negative() {
        assert_eq!(fee_micro(1, 50), 1, "any positive fee is at least one micro");
        assert_eq!(fee_micro(199, 50), 1);
        assert_eq!(fee_micro(200, 50), 1);
        assert_eq!(fee_micro(201, 50), 2);
        assert_eq!(fee_micro(-5, 50), 0);
        assert_eq!(fee_micro(1_000_000, 0), 0);
        assert_eq!(fee_micro(i64::MAX, 1_000), i64::MAX / 10 + 1, "no overflow at the extremes");
    }

    #[test]
    fn futures_notional_uses_tick_value() {
        assert_eq!(trade_notional_micro(false, 430, 2, 10_000), 8_600_000);
        assert_eq!(trade_notional_micro(false, 430, 2, 0), 0);
        assert_eq!(trade_notional_micro(true, 0, 2, 0), 0);
    }
}
