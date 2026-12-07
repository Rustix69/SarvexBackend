//! Maths for the market charts: the market-implied result of a strike ladder, its history, the series
//! curve (realized and market-implied), and order flow. Pure functions only (no database, no I/O), so
//! everything here is unit-tested. The same formulas run in the frontend (`frontend/src/eventImplied.js`,
//! `probChartMath.js`); keep the two in step.
//!
//! Prices are YES prices in ticks of a $1 binary contract (1..=99), so a price of 46 is a 46% chance.
//!
//! Market-implied result of an event with strikes K1 < K2 < ... < Kn:
//!   S(K)              = P(result > K)          ("below K" at price p gives S(K) = 1 - p)
//!   P(Ki < r <= Ki+1) = S(Ki) - S(Ki+1)
//!   P(r <= K1)        = 1 - S(K1),   P(r > Kn) = S(Kn)
//!   implied           = sum over ranges of P(range) * middle(range)
//! The two outer ranges sit half a strike step beyond the ladder. Prices are noisy (a higher strike can
//! trade above a lower one), so S is first made non-increasing with a pool-adjacent-violators fit.

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Whether a strike contract pays when the result is above or below its strike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Comparator {
    Above,
    Below,
}

/// One priced strike of an event.
#[derive(Debug, Clone, PartialEq)]
pub struct StrikeQuote {
    pub ticker: String,
    pub strike: f64,
    pub comparator: Comparator,
    /// YES price in ticks (1..=99); `None` when the strike has no price yet.
    pub price_ticks: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    /// Lower edge; `None` for the range below the lowest strike.
    pub lo: Option<f64>,
    /// Upper edge; `None` for the range above the highest strike.
    pub hi: Option<f64>,
    /// The value the range counts as in the weighted average.
    pub mid: f64,
    pub prob: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CurvePoint {
    pub strike: f64,
    pub ticker: String,
    /// P(result > strike) from the prices, before the non-increasing fit.
    pub raw: f64,
    /// P(result > strike) after the fit; this is what the result uses.
    pub above: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Median {
    pub value: f64,
    /// `below`: the median is under the lowest strike; `above`: over the highest. `None`: inside the ladder.
    pub bound: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Implied {
    pub expected: f64,
    pub median: Median,
    /// Smallest gap between neighbouring strikes.
    pub step: f64,
    /// True when some prices were out of order and had to be averaged.
    pub smoothed: bool,
    /// Probability the result falls outside the listed strikes; above ~0.2 the estimate leans on the tails.
    pub tail_mass: f64,
    pub strikes_priced: usize,
    pub curve: Vec<CurvePoint>,
    pub buckets: Vec<Bucket>,
}

/// Probability 0..=1 from a YES price in ticks.
pub fn price_to_prob(ticks: f64) -> f64 {
    (ticks / 100.0).clamp(0.0, 1.0)
}

/// Best non-increasing least-squares fit to `values` (equal weights): pool adjacent violators.
pub fn non_increasing(values: &[f64]) -> Vec<f64> {
    let mut blocks: Vec<(f64, usize)> = Vec::with_capacity(values.len());
    for &v in values {
        blocks.push((v, 1));
        while blocks.len() > 1 {
            let (bs, bn) = blocks[blocks.len() - 1];
            let (as_, an) = blocks[blocks.len() - 2];
            if as_ / an as f64 >= bs / bn as f64 {
                break;
            }
            blocks.truncate(blocks.len() - 2);
            blocks.push((as_ + bs, an + bn));
        }
    }
    blocks.into_iter().flat_map(|(sum, n)| std::iter::repeat_n(sum / n as f64, n)).collect()
}

/// The market-implied result of a strike ladder; `None` with fewer than two priced strikes.
pub fn implied_from_strikes(strikes: &[StrikeQuote]) -> Option<Implied> {
    let mut priced: Vec<(f64, f64, &str)> = strikes
        .iter()
        .filter(|s| s.strike.is_finite())
        .filter_map(|s| {
            let p = price_to_prob(s.price_ticks?);
            let above = match s.comparator {
                Comparator::Above => p,
                Comparator::Below => 1.0 - p,
            };
            Some((s.strike, above, s.ticker.as_str()))
        })
        .collect();
    priced.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Two contracts on the same strike: average them.
    let mut merged: Vec<(f64, f64, usize, String)> = Vec::new();
    for (k, above, ticker) in priced {
        match merged.last_mut() {
            Some(last) if last.0 == k => {
                last.1 += above;
                last.2 += 1;
            }
            _ => merged.push((k, above, 1, ticker.to_owned())),
        }
    }
    let n = merged.len();
    if n < 2 {
        return None;
    }
    let raw: Vec<f64> = merged.iter().map(|m| m.1 / m.2 as f64).collect();
    let fit: Vec<f64> = non_increasing(&raw).into_iter().map(|v| v.clamp(0.0, 1.0)).collect();
    let smoothed = fit.iter().zip(&raw).any(|(f, r)| (f - r).abs() > 1e-9);
    let ks: Vec<f64> = merged.iter().map(|m| m.0).collect();
    let first_step = ks[1] - ks[0];
    let last_step = ks[n - 1] - ks[n - 2];

    let mut buckets = Vec::with_capacity(n + 1);
    buckets.push(Bucket { lo: None, hi: Some(ks[0]), mid: ks[0] - first_step / 2.0, prob: 1.0 - fit[0] });
    for i in 0..n - 1 {
        buckets.push(Bucket { lo: Some(ks[i]), hi: Some(ks[i + 1]), mid: (ks[i] + ks[i + 1]) / 2.0, prob: fit[i] - fit[i + 1] });
    }
    buckets.push(Bucket { lo: Some(ks[n - 1]), hi: None, mid: ks[n - 1] + last_step / 2.0, prob: fit[n - 1] });

    let total: f64 = buckets.iter().map(|b| b.prob).sum();
    let total = if total > 0.0 { total } else { 1.0 };
    let expected = buckets.iter().map(|b| b.prob * b.mid).sum::<f64>() / total;

    // Median: where S crosses 50%, interpolated between strikes; outside the ladder it is only a bound.
    let median = if fit[0] <= 0.5 {
        Median { value: ks[0], bound: (fit[0] < 0.5).then_some("below") }
    } else if fit[n - 1] >= 0.5 {
        Median { value: ks[n - 1], bound: (fit[n - 1] > 0.5).then_some("above") }
    } else {
        let i = (0..n - 1).find(|&j| fit[j] >= 0.5 && fit[j + 1] <= 0.5).unwrap_or(0);
        let span = fit[i] - fit[i + 1];
        let value = if span > 0.0 { ks[i] + (fit[i] - 0.5) / span * (ks[i + 1] - ks[i]) } else { (ks[i] + ks[i + 1]) / 2.0 };
        Median { value, bound: None }
    };

    Some(Implied {
        expected,
        median,
        step: first_step.min(last_step),
        smoothed,
        tail_mass: buckets[0].prob + buckets[buckets.len() - 1].prob,
        strikes_priced: n,
        curve: merged
            .iter()
            .enumerate()
            .map(|(i, m)| CurvePoint { strike: m.0, ticker: m.3.clone(), raw: raw[i], above: fit[i] })
            .collect(),
        buckets,
    })
}

// ---------------------------------------------------------------- reading strike contracts

/// The strike in a ticker like `SX-USCPIYOY-26DEC-T3.25` (the text after the last `-T`).
pub fn strike_from_ticker(ticker: &str) -> Option<f64> {
    let (_, tail) = ticker.rsplit_once("-T")?;
    if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit() || b == b'.') || tail.matches('.').count() > 1 {
        return None;
    }
    tail.parse().ok().filter(|v: &f64| v.is_finite())
}

/// Above or below from a stored payoff rule (`range` with only `lo` = above, only `hi` = below), falling back
/// to the words in the question.
pub fn comparator_of(payoff_rule: Option<&Value>, question: &str) -> Option<Comparator> {
    if let Some(rule) = payoff_rule.filter(|r| r.get("type").and_then(Value::as_str) == Some("range")) {
        let lo = rule.get("lo").is_some_and(|v| !v.is_null());
        let hi = rule.get("hi").is_some_and(|v| !v.is_null());
        match (lo, hi) {
            (true, false) => return Some(Comparator::Above),
            (false, true) => return Some(Comparator::Below),
            _ => {}
        }
    }
    let q = question.to_ascii_lowercase();
    let has = |w: &str| q.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t == w);
    if has("below") || has("under") || q.contains("less than") {
        Some(Comparator::Below)
    } else if has("above") || has("over") || q.contains("more than") || q.contains("exceed") {
        Some(Comparator::Above)
    } else {
        None
    }
}

// ---------------------------------------------------------------- history

/// A strike for history: which ticker it is and where it sits.
#[derive(Debug, Clone, PartialEq)]
pub struct StrikeRef {
    pub ticker: String,
    pub strike: f64,
    pub comparator: Comparator,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryPoint {
    /// Unix milliseconds.
    pub ts: i64,
    pub value: f64,
    /// How many strikes had a price at this point.
    pub strikes: usize,
}

/// The implied result over time. At each candle time every strike carries its latest close (a strike with
/// no trade yet is left out), so the line only moves on real trades. `now` appends a last point at the
/// current prices. With a single strike the series is that contract's chance in percent instead.
///
/// `closes`: ticker -> [(unix ms, close ticks)] in any order.
pub fn implied_history(
    strikes: &[StrikeRef],
    closes: &BTreeMap<String, Vec<(i64, f64)>>,
    now: Option<(i64, &BTreeMap<String, f64>)>,
) -> Vec<HistoryPoint> {
    let single = strikes.len() == 1;
    let mut events: Vec<(i64, &str, f64)> = strikes
        .iter()
        .flat_map(|s| closes.get(&s.ticker).into_iter().flatten().map(move |&(t, c)| (t, s.ticker.as_str(), c)))
        .collect();
    events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let mut last: BTreeMap<&str, f64> = BTreeMap::new();
    let mut out = Vec::new();
    let point = |t: i64, last: &BTreeMap<&str, f64>, out: &mut Vec<HistoryPoint>| {
        if single {
            if let Some(&c) = last.get(strikes[0].ticker.as_str()) {
                out.push(HistoryPoint { ts: t, value: c, strikes: 1 });
            }
            return;
        }
        let quotes: Vec<StrikeQuote> = strikes
            .iter()
            .map(|s| StrikeQuote { ticker: s.ticker.clone(), strike: s.strike, comparator: s.comparator, price_ticks: last.get(s.ticker.as_str()).copied() })
            .collect();
        if let Some(r) = implied_from_strikes(&quotes) {
            out.push(HistoryPoint { ts: t, value: r.expected, strikes: r.strikes_priced });
        }
    };
    for i in 0..events.len() {
        last.insert(events[i].1, events[i].2);
        if i + 1 == events.len() || events[i + 1].0 != events[i].0 {
            point(events[i].0, &last, &mut out);
        }
    }
    if let Some((now_ms, prices)) = now {
        let mut changed = false;
        for s in strikes {
            if let Some(&p) = prices.get(&s.ticker) {
                last.insert(s.ticker.as_str(), p.clamp(1.0, 99.0));
                changed = true;
            }
        }
        if changed && out.last().is_none_or(|p| now_ms > p.ts) {
            point(now_ms, &last, &mut out);
        }
    }
    out
}

// ---------------------------------------------------------------- series curve

#[derive(Debug, Clone, PartialEq)]
pub struct SeriesEvent {
    pub event_ticker: String,
    pub title: String,
    /// Unix milliseconds.
    pub resolves_at: i64,
    /// Finalized numeric result in grid units (divide by `outcome_divider`), if the event has one.
    pub finalized_value: Option<i64>,
    pub outcome_divider: i64,
    /// The event's open strikes, priced now.
    pub strikes: Vec<StrikeQuote>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeriesPoint {
    pub ts: i64,
    pub value: f64,
    pub event_ticker: String,
    pub title: String,
    /// Strikes that priced an implied point; 0 for realized points.
    pub strikes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeriesCurve {
    pub realized: Vec<SeriesPoint>,
    pub implied: Vec<SeriesPoint>,
}

/// One point per event at its resolution date: the finalized result where there is one, otherwise the
/// market-implied value of its open strikes. Events with neither are left out.
pub fn series_curve(events: &[SeriesEvent]) -> SeriesCurve {
    let mut realized = Vec::new();
    let mut implied = Vec::new();
    for e in events {
        if let Some(v) = e.finalized_value {
            let div = if e.outcome_divider > 0 { e.outcome_divider } else { 1 };
            realized.push(SeriesPoint { ts: e.resolves_at, value: v as f64 / div as f64, event_ticker: e.event_ticker.clone(), title: e.title.clone(), strikes: 0 });
        } else if let Some(r) = implied_from_strikes(&e.strikes) {
            implied.push(SeriesPoint { ts: e.resolves_at, value: r.expected, event_ticker: e.event_ticker.clone(), title: e.title.clone(), strikes: r.strikes_priced });
        }
    }
    realized.sort_by_key(|p| p.ts);
    implied.sort_by_key(|p| p.ts);
    SeriesCurve { realized, implied }
}

// ---------------------------------------------------------------- order flow

/// One fill as the flow calculation needs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowFill {
    /// Unix milliseconds.
    pub ts: i64,
    /// YES price in ticks.
    pub price_ticks: i64,
    pub count: i64,
    /// Proto `Side` of the taker (1 YES, 2 NO) and `Action` (1 BUY, 2 SELL).
    pub taker_side: i32,
    pub taker_action: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowSide {
    Yes,
    No,
}

/// Which side the aggressor was buying. Buying YES or selling NO pushes the price up ("Yes buying");
/// buying NO or selling YES pushes it down ("No buying").
pub fn flow_side(taker_side: i32, taker_action: i32) -> Option<FlowSide> {
    match (taker_side, taker_action) {
        (1, 1) | (2, 2) => Some(FlowSide::Yes),
        (2, 1) | (1, 2) => Some(FlowSide::No),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowBucket {
    /// Bucket start, unix milliseconds.
    pub ts: i64,
    /// Dollars paid by Yes buyers (count x YES price) and by No buyers (count x NO price), in micro-USDC.
    pub yes_micro_usdc: i64,
    pub no_micro_usdc: i64,
    pub yes_contracts: i64,
    pub no_contracts: i64,
    pub fills: i64,
    /// Running total of (yes - no) dollars from the first bucket, in micro-USDC.
    pub net_cumulative_micro_usdc: i64,
}

/// Groups fills into `bucket_ms` buckets aligned to the Unix epoch. Only buckets with fills are returned,
/// oldest first. `payout_ticks` is the binary payout (100), so a NO buyer pays `payout - price`.
pub fn order_flow(fills: &[FlowFill], bucket_ms: i64, payout_ticks: i64) -> Vec<FlowBucket> {
    let bucket_ms = bucket_ms.max(1);
    let mut by: BTreeMap<i64, FlowBucket> = BTreeMap::new();
    // One tick of a $1 contract is $0.01 = 10_000 micro-USDC.
    let micro_per_tick = 1_000_000 / payout_ticks.max(1);
    for f in fills {
        let Some(side) = flow_side(f.taker_side, f.taker_action) else { continue };
        let start = f.ts.div_euclid(bucket_ms) * bucket_ms;
        let b = by.entry(start).or_insert(FlowBucket { ts: start, yes_micro_usdc: 0, no_micro_usdc: 0, yes_contracts: 0, no_contracts: 0, fills: 0, net_cumulative_micro_usdc: 0 });
        b.fills += 1;
        match side {
            FlowSide::Yes => {
                b.yes_contracts += f.count;
                b.yes_micro_usdc += f.count * f.price_ticks * micro_per_tick;
            }
            FlowSide::No => {
                b.no_contracts += f.count;
                b.no_micro_usdc += f.count * (payout_ticks - f.price_ticks) * micro_per_tick;
            }
        }
    }
    let mut net = 0i64;
    by.into_values()
        .map(|mut b| {
            net += b.yes_micro_usdc - b.no_micro_usdc;
            b.net_cumulative_micro_usdc = net;
            b
        })
        .collect()
}

/// Mid price from the best bid and ask in ticks; `None` unless both sides exist.
pub fn mid_ticks(best_bid: Option<i64>, best_ask: Option<i64>) -> Option<f64> {
    match (best_bid, best_ask) {
        (Some(b), Some(a)) if a >= b => Some((a + b) as f64 / 2.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }
    fn above(ticker: &str, strike: f64, ticks: f64) -> StrikeQuote {
        StrikeQuote { ticker: ticker.into(), strike, comparator: Comparator::Above, price_ticks: Some(ticks) }
    }

    #[test]
    fn worked_example_from_the_write_up() {
        // 3.00 / 3.25 / 3.50 at 66 / 46 / 30 -> 3.23%.
        let r = implied_from_strikes(&[above("a", 3.0, 66.0), above("b", 3.25, 46.0), above("c", 3.5, 30.0)]).unwrap();
        close(r.expected, 0.34 * 2.875 + 0.20 * 3.125 + 0.16 * 3.375 + 0.30 * 3.625);
        assert_eq!(format!("{:.2}", r.expected), "3.23");
        assert!(!r.smoothed);
        close(r.tail_mass, 0.64);
    }

    #[test]
    fn buckets_and_median() {
        let r = implied_from_strikes(&[above("a", 3.0, 90.0), above("b", 4.0, 60.0), above("c", 5.0, 20.0)]).unwrap();
        let probs: Vec<i64> = r.buckets.iter().map(|b| (b.prob * 100.0).round() as i64).collect();
        assert_eq!(probs, vec![10, 30, 40, 20]);
        close(r.expected, 0.1 * 2.5 + 0.3 * 3.5 + 0.4 * 4.5 + 0.2 * 5.5);
        close(r.median.value, 4.25);
        assert_eq!(r.median.bound, None);
        assert_eq!(r.step, 1.0);
    }

    #[test]
    fn out_of_order_prices_are_pooled() {
        let fit = non_increasing(&[0.93, 0.94, 0.98, 0.5]);
        for v in &fit[..3] {
            close(*v, 0.95);
        }
        close(fit[3], 0.5);
        assert_eq!(non_increasing(&[0.9, 0.7, 0.4]), vec![0.9, 0.7, 0.4]);
        let r = implied_from_strikes(&[above("a", 1.0, 93.0), above("b", 1.25, 94.0), above("c", 1.5, 98.0), above("d", 1.75, 10.0)]).unwrap();
        assert!(r.smoothed);
        assert!(r.buckets.iter().all(|b| b.prob >= -1e-12));
        close(r.buckets.iter().map(|b| b.prob).sum(), 1.0);
    }

    #[test]
    fn below_strikes_duplicates_and_too_few() {
        let below = StrikeQuote { ticker: "b".into(), strike: 4.0, comparator: Comparator::Below, price_ticks: Some(40.0) };
        let r = implied_from_strikes(&[above("a", 3.0, 90.0), below, above("c", 5.0, 20.0)]).unwrap();
        close(r.curve[1].above, 0.6);
        // Same strike twice is averaged.
        let r = implied_from_strikes(&[above("a", 3.0, 80.0), above("a2", 3.0, 60.0), above("b", 4.0, 20.0)]).unwrap();
        close(r.curve[0].above, 0.7);
        assert_eq!(r.strikes_priced, 2);
        assert!(implied_from_strikes(&[above("a", 1.0, 50.0)]).is_none());
        let unpriced = StrikeQuote { ticker: "b".into(), strike: 2.0, comparator: Comparator::Above, price_ticks: None };
        assert!(implied_from_strikes(&[above("a", 1.0, 50.0), unpriced]).is_none());
    }

    #[test]
    fn medians_outside_the_ladder_are_bounds() {
        let r = implied_from_strikes(&[above("a", 1.0, 30.0), above("b", 2.0, 10.0)]).unwrap();
        assert_eq!(r.median, Median { value: 1.0, bound: Some("below") });
        let r = implied_from_strikes(&[above("a", 1.0, 95.0), above("b", 2.0, 80.0)]).unwrap();
        assert_eq!(r.median, Median { value: 2.0, bound: Some("above") });
    }

    #[test]
    fn reading_strike_contracts() {
        assert_eq!(strike_from_ticker("SX-USCPIYOY-26DEC-T3.25"), Some(3.25));
        assert_eq!(strike_from_ticker("SX-BTCD-26OCT30H17-T80000"), Some(80000.0));
        assert_eq!(strike_from_ticker("SX-HIGHNY-26OCT15-B64.5"), None);
        assert_eq!(strike_from_ticker("SXF-USCPIYOY-26DEC"), None);
        assert_eq!(strike_from_ticker("SX-X-T1.2.3"), None);
        let rule = serde_json::json!({"type": "range", "lo": 326, "hi": null});
        assert_eq!(comparator_of(Some(&rule), ""), Some(Comparator::Above));
        let rule = serde_json::json!({"type": "range", "lo": null, "hi": 399});
        assert_eq!(comparator_of(Some(&rule), ""), Some(Comparator::Below));
        assert_eq!(comparator_of(None, "Will CPI be below 3%?"), Some(Comparator::Below));
        assert_eq!(comparator_of(None, "Will BTC be at or above $80,000?"), Some(Comparator::Above));
        assert_eq!(comparator_of(None, "Who wins?"), None);
    }

    #[test]
    fn history_moves_on_trades_and_ends_at_current_prices() {
        let strikes = vec![
            StrikeRef { ticker: "A".into(), strike: 3.0, comparator: Comparator::Above },
            StrikeRef { ticker: "B".into(), strike: 4.0, comparator: Comparator::Above },
        ];
        let mut closes = BTreeMap::new();
        closes.insert("A".to_owned(), vec![(2_000, 90.0), (1_000, 80.0)]);
        closes.insert("B".to_owned(), vec![(1_500, 40.0)]);
        let now: BTreeMap<String, f64> = [("A".to_owned(), 90.0), ("B".to_owned(), 20.0)].into();
        let h = implied_history(&strikes, &closes, Some((3_000, &now)));
        // t=1000 has one priced strike (no point); then 80/40, 90/40 and the marks 90/20.
        assert_eq!(h.iter().map(|p| p.ts).collect::<Vec<_>>(), vec![1_500, 2_000, 3_000]);
        close(h[0].value, 0.2 * 2.5 + 0.4 * 3.5 + 0.4 * 4.5);
        close(h[2].value, 0.1 * 2.5 + 0.7 * 3.5 + 0.2 * 4.5);
        // One strike: its chance.
        let one = implied_history(&strikes[..1], &closes, Some((3_000, &now)));
        assert_eq!(one.iter().map(|p| p.value).collect::<Vec<_>>(), vec![80.0, 90.0, 90.0]);
    }

    #[test]
    fn series_curve_realized_then_implied() {
        let ev = |t: &str, ts: i64, fin: Option<i64>, strikes: Vec<StrikeQuote>| SeriesEvent { event_ticker: t.into(), title: t.into(), resolves_at: ts, finalized_value: fin, outcome_divider: 100, strikes };
        let c = series_curve(&[
            ev("E3", 3, None, vec![above("a", 3.0, 50.0), above("b", 3.5, 20.0)]),
            ev("E1", 1, Some(425), vec![]),
            ev("E2", 2, None, vec![above("a", 3.0, 90.0), above("b", 4.0, 40.0)]),
            ev("E4", 4, None, vec![]),
        ]);
        assert_eq!(c.realized.len(), 1);
        close(c.realized[0].value, 4.25);
        assert_eq!(c.implied.iter().map(|p| p.event_ticker.as_str()).collect::<Vec<_>>(), vec!["E2", "E3"]);
        assert!(c.implied[1].value > 2.5 && c.implied[1].value < 3.5);
    }

    #[test]
    fn order_flow_buckets_and_net() {
        let f = |ts, price_ticks, count, taker_side, taker_action| FlowFill { ts, price_ticks, count, taker_side, taker_action };
        let flow = order_flow(
            &[
                f(1_000, 60, 10, 1, 1), // buy YES: $6.00 yes
                f(1_500, 60, 5, 2, 2),  // sell NO: $3.00 yes
                f(2_100, 60, 10, 2, 1), // buy NO at YES 60: pays 40 -> $4.00 no
                f(2_200, 55, 4, 1, 2),  // sell YES: no side pays 45 -> $1.80 no
                f(2_300, 55, 4, 0, 1),  // unknown side: ignored
            ],
            1_000,
            100,
        );
        assert_eq!(flow.len(), 2);
        assert_eq!((flow[0].ts, flow[0].yes_micro_usdc, flow[0].no_micro_usdc, flow[0].yes_contracts), (1_000, 9_000_000, 0, 15));
        assert_eq!((flow[1].ts, flow[1].yes_micro_usdc, flow[1].no_micro_usdc, flow[1].no_contracts, flow[1].fills), (2_000, 0, 5_800_000, 14, 2));
        assert_eq!(flow[0].net_cumulative_micro_usdc, 9_000_000);
        assert_eq!(flow[1].net_cumulative_micro_usdc, 3_200_000);
        assert_eq!(mid_ticks(Some(51), Some(54)), Some(52.5));
        assert_eq!(mid_ticks(Some(51), None), None);
    }
}
