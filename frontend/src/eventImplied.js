// The market-implied value of an event from its strike ladder, like Kalshi's "market-implied" line.
//
// Each strike K is a yes/no contract "above K" (or "below K"); its YES price is the market's
// probability that the result lands above (below) K. Read together they form one distribution:
//
//   S(K) = P(result > K)                      (a "below K" price p gives S(K) = 1 - p)
//   P(K_i < result <= K_i+1) = S(K_i) - S(K_i+1)
//   P(result <= K_1) = 1 - S(K_1),  P(result > K_n) = S(K_n)
//
// The implied value is the probability-weighted average of the buckets' middle points; the two tails
// sit half a strike step beyond the outermost strikes. Prices are noisy (a higher strike can trade above
// a lower one), so S is first made non-increasing with a pool-adjacent-violators fit.

/** Probability 0..1 from a YES price in cents (1-99); null when unknown. */
export function priceToProb(cents) {
  const n = Number(cents)
  if (cents == null || !Number.isFinite(n)) return null
  return Math.min(1, Math.max(0, n / 100))
}

/**
 * Best non-increasing fit to `values` (least squares, equal weights): the pool-adjacent-violators algorithm.
 * Returns a new array the same length.
 */
export function nonIncreasing(values) {
  const blocks = []
  for (const v of values) {
    blocks.push({ sum: v, n: 1 })
    while (blocks.length > 1) {
      const b = blocks[blocks.length - 1], a = blocks[blocks.length - 2]
      if (a.sum / a.n >= b.sum / b.n) break
      blocks.splice(blocks.length - 2, 2, { sum: a.sum + b.sum, n: a.n + b.n })
    }
  }
  return blocks.flatMap((b) => Array(b.n).fill(b.sum / b.n))
}

/**
 * @param strikes [{ strike: number, comparator: 'above' | 'below', prob: 0..1 | null, ticker? }]
 * @returns null with fewer than two priced strikes, else
 *   { expected, median, curve: [{strike, above, raw}], buckets: [{lo, hi, mid, prob}], smoothed, tailMass, step }
 */
export function impliedFromStrikes(strikes) {
  const priced = strikes
    .filter((s) => Number.isFinite(s.strike) && s.prob != null)
    .map((s) => ({ ...s, above: s.comparator === 'below' ? 1 - s.prob : s.prob }))
    .sort((a, b) => a.strike - b.strike)
  // Two contracts on the same strike: average them.
  const merged = []
  for (const s of priced) {
    const last = merged[merged.length - 1]
    if (last && last.strike === s.strike) { last.sum += s.above; last.n += 1 } else merged.push({ strike: s.strike, sum: s.above, n: 1, ticker: s.ticker })
  }
  if (merged.length < 2) return null
  const raw = merged.map((m) => m.sum / m.n)
  const fit = nonIncreasing(raw).map((v) => Math.min(1, Math.max(0, v)))
  const smoothed = fit.some((v, i) => Math.abs(v - raw[i]) > 1e-9)
  const ks = merged.map((m) => m.strike)
  const n = ks.length
  const firstStep = ks[1] - ks[0], lastStep = ks[n - 1] - ks[n - 2]

  const buckets = [{ lo: null, hi: ks[0], mid: ks[0] - firstStep / 2, prob: 1 - fit[0] }]
  for (let i = 0; i < n - 1; i++) buckets.push({ lo: ks[i], hi: ks[i + 1], mid: (ks[i] + ks[i + 1]) / 2, prob: fit[i] - fit[i + 1] })
  buckets.push({ lo: ks[n - 1], hi: null, mid: ks[n - 1] + lastStep / 2, prob: fit[n - 1] })

  const total = buckets.reduce((t, b) => t + b.prob, 0) || 1
  const expected = buckets.reduce((t, b) => t + b.prob * b.mid, 0) / total

  // Median: where S(K) crosses 50%, interpolated between strikes; outside the ladder it is only a bound.
  let median
  if (fit[0] <= 0.5) median = { value: ks[0], bound: fit[0] < 0.5 ? 'below' : null }
  else if (fit[n - 1] >= 0.5) median = { value: ks[n - 1], bound: fit[n - 1] > 0.5 ? 'above' : null }
  else {
    const i = fit.findIndex((v, j) => j < n - 1 && v >= 0.5 && fit[j + 1] <= 0.5)
    const span = fit[i] - fit[i + 1]
    median = { value: span ? ks[i] + ((fit[i] - 0.5) / span) * (ks[i + 1] - ks[i]) : (ks[i] + ks[i + 1]) / 2, bound: null }
  }

  return {
    expected,
    median,
    step: Math.min(firstStep, lastStep),
    smoothed,
    // Probability the result falls outside the ladder; above ~20% the estimate leans on the tail guesses.
    tailMass: buckets[0].prob + buckets[buckets.length - 1].prob,
    curve: merged.map((m, i) => ({ strike: m.strike, ticker: m.ticker, raw: raw[i], above: fit[i] })),
    buckets,
  }
}

// ---------------------------------------------------------------- reading markets

const STRIKE_RE = /-T(\d+(?:\.\d+)?)$/

/** The strike, comparator and display unit of a binary market, or null when it is not a strike contract. */
export function strikeOf(market) {
  const ticker = market?.ticker || ''
  const m = STRIKE_RE.exec(ticker)
  if (!m) return null
  const rule = market.payoff_rule || market.payoffRule
  let comparator = null
  if (rule?.type === 'range') comparator = rule.lo != null && rule.hi == null ? 'above' : rule.hi != null && rule.lo == null ? 'below' : null
  const q = String(market.question || '')
  if (!comparator) comparator = /\b(below|under|less than)\b/i.test(q) ? 'below' : /\b(above|over|more than|at or above|exceed)/i.test(q) ? 'above' : null
  if (!comparator) return null
  return { strike: Number(m[1]), text: m[1], comparator, ...unitOf(q, m[1]) }
}

/** "$" before or "%" / "°F" / "bp" after the strike number in the question, so values print like the strikes. */
export function unitOf(question, strikeText) {
  const q = String(question || '')
  const plain = strikeText.replace(/\.?0+$/, '') || strikeText
  for (const t of [strikeText, plain, Number(strikeText).toLocaleString('en-US', { maximumFractionDigits: 6 })]) {
    const i = q.indexOf(t)
    if (i < 0) continue
    const prefix = q[i - 1] === '$' ? '$' : ''
    const after = q.slice(i + t.length)
    const suffix = (/^\s?(%|°[CF]|bp|bps)/.exec(after) || [''])[0].trimStart()
    return { prefix, suffix }
  }
  return { prefix: '', suffix: '' }
}

/** The binary strike contracts listed under the same event as `market`, cheapest strike first. */
export function eventStrikes(market, markets) {
  const ev = market?.event_ticker || market?.eventTicker
  if (!ev) return []
  return markets
    .filter((m) => (m.event_ticker || m.eventTicker) === ev && Number(m.kind) !== 2)
    .map((m) => ({ market: m, ...strikeOf(m) }))
    .filter((s) => s.comparator)
    .sort((a, b) => a.strike - b.strike)
}

/** Formats a value like the ladder's strikes: same unit, one more decimal than the finest strike. */
export function formatImplied(value, strikes, places) {
  const decimals = places ?? Math.min(4, Math.max(0, ...strikes.map((s) => (s.text.split('.')[1] || '').length)) + 1)
  const unit = strikes[0] || { prefix: '', suffix: '' }
  return `${unit.prefix}${value.toLocaleString('en-US', { minimumFractionDigits: decimals, maximumFractionDigits: decimals })}${unit.suffix}`
}

// ---------------------------------------------------------------- history

/**
 * The implied value over time from each strike's candles. At every candle time each strike carries its
 * latest close (a strike with no trade yet is left out), so the line only moves on real trades.
 * With one strike the series is that contract's chance (0..100) instead.
 *
 * @param strikes [{ ticker, strike, comparator }]
 * @param candlesByTicker { [ticker]: [{ ts, close }] } closes in cents, any order
 * @param nowPrices { [ticker]: cents } current marks, appended as the last point at `now`
 * @returns [{ t, value, strikes }] oldest first; `strikes` = how many strikes priced that point
 */
export function impliedHistory(strikes, candlesByTicker, nowPrices = {}, now = Date.now()) {
  const single = strikes.length === 1
  const events = []
  for (const s of strikes) {
    for (const c of candlesByTicker[s.ticker] || []) {
      const t = typeof c.ts === 'number' ? c.ts : Date.parse(c.ts)
      if (Number.isFinite(t) && c.close != null) events.push({ t, ticker: s.ticker, cents: Number(c.close) })
    }
  }
  events.sort((a, b) => a.t - b.t)
  const last = {}
  const out = []
  const point = (t) => {
    if (single) {
      const cents = last[strikes[0].ticker]
      if (cents != null) out.push({ t, value: cents, strikes: 1 })
      return
    }
    const r = impliedFromStrikes(strikes.map((s) => ({ ...s, prob: priceToProb(last[s.ticker]) })))
    if (r) out.push({ t, value: r.expected, strikes: strikes.filter((s) => last[s.ticker] != null).length })
  }
  for (let i = 0; i < events.length; i++) {
    last[events[i].ticker] = events[i].cents
    if (i === events.length - 1 || events[i + 1].t !== events[i].t) point(events[i].t)
  }
  let changed = false
  for (const s of strikes) {
    const p = nowPrices[s.ticker]
    if (p != null && Number.isFinite(Number(p))) { last[s.ticker] = Math.max(1, Math.min(99, Number(p))); changed = true }
  }
  if (changed && (!out.length || now > out[out.length - 1].t)) point(now)
  return out
}

// Round axis values (1, 2, 2.5 or 5 times a power of ten) between lo and hi.
export function niceTicks(lo, hi, count = 4) {
  const raw = (hi - lo) / count
  if (!(raw > 0)) return [lo]
  const p = 10 ** Math.floor(Math.log10(raw))
  const step = [1, 2, 2.5, 5, 10].map((m) => m * p).find((v) => v >= raw)
  const out = []
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-9; v += step) out.push(Number(v.toFixed(10)))
  return out
}
