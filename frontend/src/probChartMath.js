// Geometry and data shaping for the probability chart (ProbabilityChart.jsx). No React, so node --test covers it.
import { impliedFromStrikes, priceToProb } from './eventImplied.js'

/**
 * Smooth path through points that never overshoots (monotone cubic, Fritsch–Carlson), so a line between
 * two equal values stays flat and a probability never bulges past its neighbours.
 * @param pts [{x, y}] sorted by x
 */
export function monotonePath(pts) {
  const n = pts.length
  if (!n) return ''
  const f = (v) => Number(v.toFixed(2))
  if (n === 1) return `M${f(pts[0].x)} ${f(pts[0].y)}`
  const d = [], m = new Array(n)
  for (let i = 0; i < n - 1; i++) d.push((pts[i + 1].y - pts[i].y) / Math.max(1e-9, pts[i + 1].x - pts[i].x))
  m[0] = d[0]; m[n - 1] = d[n - 2]
  for (let i = 1; i < n - 1; i++) m[i] = d[i - 1] * d[i] <= 0 ? 0 : (d[i - 1] + d[i]) / 2
  for (let i = 0; i < n - 1; i++) {
    if (d[i] === 0) { m[i] = 0; m[i + 1] = 0; continue }
    const a = m[i] / d[i], b = m[i + 1] / d[i], s = a * a + b * b
    if (s > 9) { const t = 3 / Math.sqrt(s); m[i] = t * a * d[i]; m[i + 1] = t * b * d[i] }
  }
  let out = `M${f(pts[0].x)} ${f(pts[0].y)}`
  for (let i = 0; i < n - 1; i++) {
    const h = pts[i + 1].x - pts[i].x
    out += ` C${f(pts[i].x + h / 3)} ${f(pts[i].y + (m[i] * h) / 3)} ${f(pts[i + 1].x - h / 3)} ${f(pts[i + 1].y - (m[i + 1] * h) / 3)} ${f(pts[i + 1].x)} ${f(pts[i + 1].y)}`
  }
  return out
}

const DAY = 86_400_000
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

/** Calendar-aligned time ticks (hours, days, weeks, months or years, whichever gives about `max`). */
export function timeTicks(t0, t1, max = 6) {
  const span = t1 - t0
  if (!(span > 0)) return []
  const pad2 = (n) => String(n).padStart(2, '0')
  const steps = [
    ...[1, 3, 6, 12].map((h) => ({ ms: h * 3_600_000, unit: 'hour', label: (d) => `${pad2(d.getHours())}:00` })),
    ...[1, 2, 7, 14].map((k) => ({ ms: k * DAY, unit: 'day', label: (d) => `${MONTHS[d.getMonth()]} ${d.getDate()}` })),
    ...[1, 3, 6].map((k) => ({ ms: k * 30 * DAY, months: k, unit: 'month', label: (d) => `${MONTHS[d.getMonth()]} ${String(d.getFullYear()).slice(2)}` })),
    ...[1, 2, 5, 10].map((k) => ({ ms: k * 365 * DAY, years: k, unit: 'year', label: (d) => String(d.getFullYear()) })),
  ]
  const step = steps.find((s) => span / s.ms <= max) || steps[steps.length - 1]
  const out = []
  if (step.unit === 'hour' || step.unit === 'day') {
    const start = new Date(t0)
    if (step.unit === 'day') start.setHours(0, 0, 0, 0); else start.setMinutes(0, 0, 0)
    for (let t = start.getTime(); t <= t1; t += step.ms) if (t >= t0) out.push({ t, label: step.label(new Date(t)) })
  } else {
    const d = new Date(t0)
    let y = d.getFullYear(), mo = step.unit === 'year' ? 0 : d.getMonth()
    if (step.unit === 'year') y = Math.ceil(y / step.years) * step.years
    else mo = Math.ceil(mo / step.months) * step.months
    for (;;) {
      const t = new Date(y, mo, 1).getTime()
      if (t > t1) break
      if (t >= t0) out.push({ t, label: step.label(new Date(t)) })
      if (step.unit === 'year') y += step.years; else { mo += step.months; if (mo >= 12) { y += Math.floor(mo / 12); mo %= 12 } }
    }
  }
  return out
}

/** Value of a series at time t: the latest point at or before t (null before the first point). */
export function valueAt(points, t) {
  let v = null
  for (const p of points) { if (p.t <= t) v = p.v; else break }
  return v
}

/** Nearest point in time (for curves drawn through separate events). */
export function nearestPoint(points, t) {
  let best = null
  for (const p of points) if (!best || Math.abs(p.t - t) < Math.abs(best.t - t)) best = p
  return best
}

/** Each strike's chance over time from its candles, ending at the current mark: { [ticker]: [{t, v}] }. */
export function strikeSeries(tickers, candlesByTicker, nowPrices = {}, now) {
  const out = {}
  for (const ticker of tickers) {
    const pts = (candlesByTicker[ticker] || [])
      .map((c) => ({ t: typeof c.ts === 'number' ? c.ts : Date.parse(c.ts), v: Number(c.close) }))
      .filter((p) => Number.isFinite(p.t) && Number.isFinite(p.v))
      .sort((a, b) => a.t - b.t)
    const mark = nowPrices[ticker]
    if (mark != null && Number.isFinite(Number(mark)) && (!pts.length || now > pts[pts.length - 1].t)) pts.push({ t: now, v: Math.max(1, Math.min(99, Number(mark))) })
    out[ticker] = pts
  }
  return out
}

/** The strikes worth drawing as lines: the `n` closest to a coin flip right now, in strike order. */
export function pickStrikes(strikes, n = 5) {
  return [...strikes]
    .filter((s) => s.cents != null)
    .sort((a, b) => Math.abs(a.cents - 50) - Math.abs(b.cents - 50))
    .slice(0, n)
    .sort((a, b) => a.strike - b.strike)
}

/**
 * The series curve, like Kalshi's "realized and market-implied": one point per event, at its resolution date.
 * @param events [{ event_ticker, title, expected_resolution_at, outcome_grid: { divider } }]
 * @param resolutions { [event_ticker]: { numeric_value, status, finalized_at } }
 * @param ladders { [event_ticker]: [{ strike, comparator, cents }] } the open strikes of each event
 * @returns { realized: [{t, v, event}], implied: [{t, v, event, strikes}] } oldest first
 */
export function seriesCurve(events, resolutions, ladders) {
  const realized = [], implied = []
  for (const e of events) {
    const t = Date.parse(e.expected_resolution_at)
    if (!Number.isFinite(t)) continue
    const r = resolutions[e.event_ticker]
    const final = r && (r.finalized_at || /FINAL/i.test(String(r.status || '')))
    if (final && r.numeric_value != null) {
      const div = Number(e.outcome_grid?.divider ?? e.outcome_divider) || 1
      realized.push({ t, v: Number(r.numeric_value) / div, event: e })
      continue
    }
    const ladder = ladders[e.event_ticker] || []
    const res = impliedFromStrikes(ladder.map((s) => ({ strike: s.strike, comparator: s.comparator, prob: priceToProb(s.cents) })))
    if (res) implied.push({ t, v: res.expected, event: e, strikes: ladder.length })
  }
  const byT = (a, b) => a.t - b.t
  return { realized: realized.sort(byT), implied: implied.sort(byT) }
}
