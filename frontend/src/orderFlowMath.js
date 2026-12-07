// Pure helpers for the order-flow panel (no React, so they can be tested).

export const FLOW_RANGES = {
  '1H': { interval: '5m', label: 'past hour', ms: 3600e3 },
  '6H': { interval: '15m', label: 'past 6 hours', ms: 6 * 3600e3 },
  '1D': { interval: '1h', label: 'past day', ms: 86400e3 },
  '1W': { interval: '4h', label: 'past week', ms: 7 * 86400e3 },
  '1M': { interval: '1d', label: 'past month', ms: 30 * 86400e3 },
  ALL: { interval: '1d', label: 'since listing', ms: null },
}

// Query string for GET /v1/markets/{ticker}/flow. `from` is unix ms; ALL sends no from.
export function flowPath(ticker, range, now = Date.now()) {
  const r = FLOW_RANGES[range] || FLOW_RANGES['1D']
  const q = [`interval=${r.interval}`, 'limit=500']
  if (r.ms) q.push(`from=${Math.floor((now - r.ms) / 1000)}`)
  return `/v1/markets/${encodeURIComponent(ticker)}/flow?${q.join('&')}`
}

const usd = (micro) => Number(micro || 0) / 1e6

// Normalise API buckets: dollars, sorted by time, running net recomputed when the API omits it.
export function flowSeries(body) {
  const buckets = [...(body?.buckets || [])].sort((a, b) => Number(a.ts) - Number(b.ts))
  let net = 0
  return buckets.map((b) => {
    const yes = usd(b.yes_micro_usdc)
    const no = usd(b.no_micro_usdc)
    net += yes - no
    const cum = b.net_cumulative_micro_usdc != null ? usd(b.net_cumulative_micro_usdc) : net
    return { t: Number(b.ts), yes, no, yesContracts: Number(b.yes_contracts || 0), noContracts: Number(b.no_contracts || 0), fills: Number(b.fills || 0), net: cum }
  })
}

// Compact dollars: $12, $1.2k, $3.4M.
export function fmtUsd(v) {
  const a = Math.abs(v)
  const sign = v < 0 ? '-' : ''
  if (a >= 1e6) return `${sign}$${(a / 1e6).toFixed(1)}M`
  if (a >= 1e3) return `${sign}$${(a / 1e3).toFixed(1)}k`
  return `${sign}$${Math.round(a)}`
}

// Scales for the chart: bars use a symmetric axis around zero, the net line has its own symmetric axis.
export function flowScales(points) {
  const barMax = Math.max(1, ...points.map((p) => Math.max(p.yes, p.no)))
  const netMax = Math.max(1, ...points.map((p) => Math.abs(p.net)))
  return { barMax, netMax }
}

// Axis ticks for a time span, evenly spaced (count + 1 points including both ends).
export function timeTickValues(t0, t1, count = 4) {
  return Array.from({ length: count + 1 }, (_, i) => t0 + ((t1 - t0) * i) / count)
}

const pad2 = (n) => String(n).padStart(2, '0')
const MON = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']
export function flowTime(t, range) {
  const d = new Date(t)
  const hm = `${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())}`
  if (range === '1H' || range === '6H' || range === '1D') return hm
  if (range === 'ALL') return `${MON[d.getUTCMonth()]} ${d.getUTCDate()}, ${d.getUTCFullYear()}`
  return `${d.getUTCDate()} ${MON[d.getUTCMonth()]} ${hm}`
}

// Header numbers from fills already on the page. Volume = contracts x price / 100 in dollars.
export function marketStats(fills, bestBid, bestAsk) {
  const price = (f) => Number(f.price_ticks ?? f.priceTicks ?? 0)
  const count = (f) => Number(f.count ?? f.qty ?? 0)
  const seq = (f) => Number(f.global_seq ?? f.globalSeq ?? f.seq ?? 0)
  const volume = fills.reduce((s, f) => s + (count(f) * price(f)) / 100, 0)
  const latest = fills.length ? [...fills].sort((a, b) => seq(a) - seq(b)).at(-1) : null
  const spread = bestBid && bestAsk ? bestAsk - bestBid : null
  return { bid: bestBid || null, ask: bestAsk || null, spread, last: latest ? price(latest) : null, volume, fills: fills.length }
}
