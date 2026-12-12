import { useEffect, useMemo, useRef, useState } from 'react'
import { eventStrikes, niceTicks } from './eventImplied'
import { monotonePath } from './probChartMath'
import { MarketStats } from './OrderFlow'
import { FLOW_RANGES, flowPath, flowSeries, flowTime, fmtUsd, marketStats, timeTickValues } from './orderFlowMath'

// "Price & order flow": one panel with the mid line, the high/low band and the fills on top, the Yes/No
// order flow and its running net underneath, both on the same time axis (see the design file).
//
// Data: candles (last trade per interval), flow buckets (Yes/No buying per interval) and quote history (the best
// bid and ask, sampled by gw-rest every minute: GET /v1/markets/{t}/quotes). Mid and the Bid / Ask band come from
// the quotes. Before the sampler started there are no quotes, so those early intervals fall back to the last
// trade price (dashed line, no band, "—" in the tooltip).
const STEP_MS = { '5m': 300e3, '15m': 900e3, '1h': 3600e3, '4h': 4 * 3600e3, '1d': 86400e3 }
const MH = 300, FH = 104, FT = 340, H = 470
const PAD = { l: 8, r: 70, t: 10 }
const GREEN = '#7fd6a4', ROSE = '#d98a96', SILVER = '#c9c9c9', GOLD = '#c8a96a'
const REFRESH_MS = 60_000
const enc = encodeURIComponent

export default function PriceFlowChart({ market, markets = [], fills, bestBid, bestAsk, getPublic }) {
  const ticker = market.ticker
  const [range, setRange] = useState('1D')
  const [show, setShow] = useState({ mid: true, band: true, fills: true })
  const [data, setData] = useState({ key: '', candles: [], flow: [], fills: [], quotes: [], seed: null, at: 0 })
  const [hover, setHover] = useState(null)
  const wrap = useRef(null)
  const [W, setW] = useState(800)

  useEffect(() => {
    const el = wrap.current
    if (!el) return undefined
    const measure = () => setW(Math.max(320, Math.round(el.clientWidth)))
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const key = `${ticker}:${range}`
  useEffect(() => {
    let on = true
    const r = FLOW_RANGES[range]
    const step = STEP_MS[r.interval]
    const limit = r.ms ? Math.min(500, Math.ceil(r.ms / step) + 1) : 365
    const load = async () => {
      const [c, f, qh] = await Promise.all([
        getPublic(`/v1/markets/${enc(ticker)}/candles?interval=${r.interval}&limit=${limit}`).catch(() => null),
        getPublic(flowPath(ticker, range)).catch(() => null),
        getPublic(`/v1/markets/${enc(ticker)}/quotes?interval=${r.interval}&limit=${limit}${r.ms ? `&from=${enc(new Date(Date.now() - r.ms).toISOString())}` : ''}`).catch(() => null),
      ])
      // Fills come oldest first, so one request would only cover the start of a busy window. Sample the window in
      // equal slices instead, so the bubbles spread across the whole chart.
      const end = Date.now()
      const first = c?.candles?.length ? Date.parse(c.candles[0].ts) : end - 86400e3
      const begin = r.ms ? end - r.ms : first
      const SLICES = 12
      const width = (end - begin) / SLICES
      const parts = await Promise.all(Array.from({ length: SLICES }, (_, i) => {
        const from = new Date(begin + i * width).toISOString()
        const to = new Date(begin + (i + 1) * width).toISOString()
        return getPublic(`/v1/markets/${enc(ticker)}/fills?limit=30&from_time=${enc(from)}&to_time=${enc(to)}`).then((b) => b?.fills || []).catch(() => [])
      }))
      const fl = { fills: parts.flat() }
      const bubbles = (fl?.fills || []).map((x) => ({ t: Date.parse(x.ts), price: Number(x.price_ticks), qty: Number(x.count || 1), side: x.aggressor_side === 'NO' ? 'no' : 'yes' })).filter((x) => Number.isFinite(x.t))
      if (on) setData({ key, candles: c?.candles || [], flow: flowSeries(f), fills: bubbles, quotes: qh?.quotes || [], seed: qh?.seed || null, at: Date.now() })
    }
    load()
    const timer = setInterval(load, REFRESH_MS)
    return () => { on = false; clearInterval(timer) }
  }, [key, ticker, range, getPublic])

  const loaded = data.key === key
  const stepMs = STEP_MS[FLOW_RANGES[range].interval]

  // One point per interval from the first candle to now; an interval with no trade carries the last close.
  const model = useMemo(() => {
    if (!loaded) return null
    const byT = new Map(data.candles.map((c) => [Date.parse(c.ts), c]))
    const flowBy = new Map(data.flow.map((f) => [f.t, f]))
    const quoteBy = new Map(data.quotes.map((q) => [Date.parse(q.ts), q]))
    const firsts = [...byT.keys(), ...quoteBy.keys()]
    if (!firsts.length) return null
    const start = Math.min(...firsts)
    const end = Math.max(...firsts, Math.floor(data.at / stepMs) * stepMs)
    const pts = []
    let close = null
    let net = 0
    // The last quote before the window seeds the first intervals.
    let quote = data.seed && data.seed.bid != null && data.seed.ask != null ? data.seed : null
    let mid = quote ? quote.mid : null
    for (let t = start, n = 0; t <= end && n < 600; t += stepMs, n += 1) {
      const c = byT.get(t)
      if (c) close = Number(c.close)
      const q = quoteBy.get(t)
      if (q) {
        if (q.bid != null && q.ask != null) { quote = q; mid = q.mid } else if (quote) quote = { ...quote, bid: q.bid ?? quote.bid, ask: q.ask ?? quote.ask }
      }
      const est = mid == null
      const value = est ? close : mid
      if (value == null) continue
      const fl = flowBy.get(t)
      const yes = fl?.yes || 0
      const no = fl?.no || 0
      net += yes - no
      pts.push({ t, mid: value, est, bid: quote?.bid ?? null, ask: quote?.ask ?? null, hi: c ? Number(c.high) : value, lo: c ? Number(c.low) : value, yes, no, fills: fl?.fills || 0, yesN: fl?.yesContracts || 0, noN: fl?.noContracts || 0, net })
    }
    return pts.length ? pts : null
  }, [loaded, data, stepMs])

  const own = eventStrikes(market, markets).find((s) => s.market.ticker === ticker)
  const strikeLabel = own ? `${own.comparator === 'below' ? 'Below' : 'Above'} ${own.prefix}${own.text}${own.suffix}` : ''
  const stats = marketStats(fills, bestBid, bestAsk)
  const liveMid = bestBid && bestAsk ? (bestBid + bestAsk) / 2 : null
  const fmtMid = (v) => `${Number(v.toFixed(1))}%`
  // While hovering, the mid is shown as a price in cents.
  const fmtCents = (v) => `${Number(v.toFixed(1))}¢`

  let plot
  let head = { value: liveMid != null ? fmtMid(liveMid) : null, change: null }
  if (!loaded) plot = <div className="pfc-empty">Loading…</div>
  else if (!model) plot = <div className="pfc-empty">No trades in this range yet.</div>
  else {
    // The latest interval ends on the live book, so the chart meets the axis tags.
    const pts = model.map((p, i) => (i === model.length - 1 && bestBid && bestAsk ? { ...p, bid: bestBid, ask: bestAsk, mid: (bestBid + bestAsk) / 2, est: false } : p))
    const t0 = pts[0].t
    const t1 = pts.at(-1).t + stepMs * 0.6
    const lows = pts.map((p) => (p.est ? p.lo : Math.min(p.lo, p.bid ?? p.lo))), highs = pts.map((p) => (p.est ? p.hi : Math.max(p.hi, p.ask ?? p.hi)))
    let lo = Math.min(...lows, bestBid || Infinity), hi = Math.max(...highs, bestAsk || -Infinity)
    const pad = Math.max(1, (hi - lo) * 0.08)
    lo -= pad; hi += pad
    const x = (t) => PAD.l + ((t - t0) / (t1 - t0)) * (W - PAD.l - PAD.r)
    const y = (v) => PAD.t + (1 - (v - lo) / (hi - lo)) * (MH - PAD.t)
    const last = pts.at(-1)
    const change = last.mid - pts[0].mid
    const shown = hover != null ? pts[hover] : last
    head = { value: hover != null ? fmtCents(shown.mid) : fmtMid(liveMid ?? last.mid), change: hover != null ? null : change, at: hover != null ? flowTime(shown.t, range) : null }

    const inRange = (f) => f.t >= t0 && f.t <= t1
    const firstReal = pts.findIndex((p) => !p.est)
    const mids = pts.map((p) => ({ x: x(p.t), y: y(p.mid) }))
    const realPts = firstReal < 0 ? [] : mids.slice(firstReal)
    const estPts = firstReal < 0 ? mids : mids.slice(0, firstReal + 1)
    // Bid / ask as steps over the intervals that have a quote.
    const quoted = pts.filter((p) => !p.est && p.bid != null && p.ask != null)
    const step = (list, key) => list.map((p, i) => `${i ? `H${x(p.t).toFixed(1)} V` : `M${x(p.t).toFixed(1)} `}${y(p[key]).toFixed(1)}`).join(' ') + ` H${x(t1).toFixed(1)}`
    // Back along the bid steps, right to left, to close the band.
    const bandBack = quoted.slice(1).map((_, k) => { const i = quoted.length - 1 - k; return `H${x(quoted[i].t).toFixed(1)} V${y(quoted[i - 1].bid).toFixed(1)} ` }).join('')
    const ticks = niceTicks(lo, hi, 4)

    // Axis tags: ask (rose), mid (silver), bid (green), nudged apart so they never overlap.
    const tags = []
    if (show.band && bestAsk) tags.push({ v: bestAsk, text: `${bestAsk}¢`, fill: '#0d0d0d', color: ROSE })
    if (show.mid && liveMid != null) tags.push({ v: liveMid, text: fmtMid(liveMid), fill: SILVER, color: '#0a0a0a' })
    if (show.band && bestBid) tags.push({ v: bestBid, text: `${bestBid}¢`, fill: '#0d0d0d', color: GREEN })
    tags.sort((a, b) => b.v - a.v).forEach((t, i) => { t.y = y(t.v); if (i && t.y < tags[i - 1].y + 18) t.y = tags[i - 1].y + 18 })

    // Order flow: Yes buying above the zero line, No buying below, running net as a gold line.
    const base = FT + FH / 2
    const vmax = Math.max(1, ...pts.map((p) => Math.max(p.yes, p.no)))
    const nmax = Math.max(1, ...pts.map((p) => Math.abs(p.net)))
    const bw = Math.max(1, (x(t0 + stepMs) - x(t0)) * 0.7)
    const netPts = pts.map((p) => ({ x: x(p.t) + bw / 2, y: base - (p.net / nmax) * (FH / 2 - 8) }))
    const plotR = W - PAD.r
    const xt = timeTickValues(t0, last.t, 4)

    const onMove = (e) => {
      const r = e.currentTarget.getBoundingClientRect()
      const px = ((e.clientX - r.left) / r.width) * W
      const t = t0 + ((px - PAD.l) / (plotR - PAD.l)) * (t1 - t0)
      setHover(Math.max(0, Math.min(pts.length - 1, Math.round((t - t0) / stepMs))))
    }
    const hp = hover != null ? pts[hover] : null
    const hx = hp ? x(hp.t) : 0
    const hy = hp ? y(hp.mid) : 0
    const tl = hp ? flowTime(hp.t, range) : ''
    const tw = tl.length * 6.4 + 12
    const tx = Math.min(plotR - tw, Math.max(PAD.l, hx - tw / 2))

    plot = (
      <div className="pfc-plot">
        <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Price and order flow chart" onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
          <defs>
            <linearGradient id="pfcband" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stopColor={SILVER} stopOpacity=".10" /><stop offset="1" stopColor={SILVER} stopOpacity=".04" /></linearGradient>
            <clipPath id="pfcclip"><rect x={PAD.l} y={PAD.t} width={plotR - PAD.l} height={MH - PAD.t} /></clipPath>
          </defs>
          {ticks.map((v) => <g key={v}><line className="grid" x1={PAD.l} x2={plotR} y1={y(v)} y2={y(v)} /><text className="axis" x={plotR + 10} y={y(v) + 3.5}>{v}%</text></g>)}
          {xt.map((t, i) => <text key={i} className="axis" x={Math.min(x(t), plotR)} y={FT + FH + 20} textAnchor={i === 0 ? 'start' : i === xt.length - 1 ? 'end' : 'middle'}>{flowTime(t, range)}</text>)}
          <g clipPath="url(#pfcclip)">
            {show.band && quoted.length > 1 && <>
              <path d={`${step(quoted, 'ask')} V${y(quoted.at(-1).bid).toFixed(1)} ${bandBack}Z`} fill="url(#pfcband)" />
              <path d={step(quoted, 'ask')} fill="none" stroke={ROSE} strokeOpacity=".55" strokeWidth="1" />
              <path d={step(quoted, 'bid')} fill="none" stroke={GREEN} strokeOpacity=".55" strokeWidth="1" />
            </>}
            {show.mid && estPts.length > 1 && <path d={monotonePath(estPts)} fill="none" stroke={SILVER} strokeOpacity=".5" strokeWidth="1.5" strokeDasharray="3 3" strokeLinejoin="round" />}
            {show.mid && realPts.length > 1 && <path d={monotonePath(realPts)} fill="none" stroke={SILVER} strokeWidth="1.75" strokeLinejoin="round" />}
            {show.fills && data.fills.filter(inRange).map((f, i) => {
              const c = f.side === 'no' ? ROSE : GREEN
              return <circle key={i} cx={x(f.t).toFixed(1)} cy={y(f.price).toFixed(1)} r={(2 + Math.sqrt(f.qty) / 7).toFixed(1)} fill={c} fillOpacity=".18" stroke={c} strokeOpacity=".85" strokeWidth="1" />
            })}
          </g>
          {show.mid && <g>
            <line x1={x(last.t)} x2={plotR} y1={y(liveMid ?? last.mid)} y2={y(liveMid ?? last.mid)} stroke={SILVER} strokeOpacity=".35" strokeDasharray="2 3" />
            <circle cx={x(last.t)} cy={y(last.mid)} r="3.5" fill={SILVER} /><circle cx={x(last.t)} cy={y(last.mid)} r="7.5" fill="none" stroke={SILVER} strokeOpacity=".35" />
          </g>}
          {tags.map((t) => <g key={t.text + t.v}><rect x={plotR + 4} y={t.y - 8} width="50" height="16" fill={t.fill} stroke={t.fill === '#0d0d0d' ? t.color : t.fill} /><text className="tag" x={plotR + 29} y={t.y + 3.5} textAnchor="middle" fill={t.color}>{t.text}</text></g>)}
          <text className="watermark" x={plotR - 8} y={PAD.t + 34} textAnchor="end">SarvaEX</text>
          <line x1={PAD.l} x2={plotR} y1={FT - 14} y2={FT - 14} stroke="#262626" />
          <text className="flowlab" x={PAD.l} y={FT + 2}>ORDER FLOW · YES BUYING ▲</text>
          <line x1={plotR - 168} x2={plotR - 154} y1={FT - 1} y2={FT - 1} stroke={GOLD} strokeWidth="1.5" />
          <text className="flowlab" x={plotR} y={FT + 2} textAnchor="end">NET FLOW, CUMULATIVE</text>
          <text className="flowlab" x={PAD.l} y={FT + FH}>NO BUYING ▼</text>
          <line x1={PAD.l} x2={plotR} y1={base} y2={base} stroke="#3f3f3f" />
          {pts.map((p, i) => {
            const hY = (p.yes / vmax) * (FH / 2 - 6), hN = (p.no / vmax) * (FH / 2 - 6), op = hover === i ? 1 : 0.7
            return <g key={p.t}>
              {hY > 0 && <rect x={x(p.t) + 1} y={base - hY} width={bw} height={hY} fill={GREEN} fillOpacity={op} />}
              {hN > 0 && <rect x={x(p.t) + 1} y={base} width={bw} height={hN} fill={ROSE} fillOpacity={op} />}
            </g>
          })}
          <path d={monotonePath(netPts)} fill="none" stroke={GOLD} strokeWidth="1.25" strokeOpacity=".9" />
          <text className="axis" x={plotR + 10} y={FT + 8}>{fmtUsd(vmax)}</text>
          <text className="axis" x={plotR + 10} y={base + 3.5}>0</text>
          <text className="axis" x={plotR + 10} y={FT + FH}>{fmtUsd(vmax)}</text>
          {hp && <g>
            <line x1={hx} x2={hx} y1={PAD.t} y2={FT + FH} stroke="#5a5a5a" />
            <line x1={PAD.l} x2={plotR} y1={hy} y2={hy} stroke="#5a5a5a" strokeDasharray="2 3" />
            <circle cx={hx} cy={hy} r="4.5" fill="#0d0d0d" stroke={SILVER} strokeWidth="2" />
            <rect x={plotR + 4} y={hy - 8} width="50" height="16" fill="#3f3f3f" /><text className="tag" x={plotR + 29} y={hy + 3.5} textAnchor="middle" fill="#e8e8e8">{fmtCents(hp.mid)}</text>
            <rect x={tx} y={FT + FH + 8} width={tw} height="16" fill="#3f3f3f" /><text className="tag" x={tx + tw / 2} y={FT + FH + 19.5} textAnchor="middle" fill="#e8e8e8">{tl}</text>
          </g>}
        </svg>
        {hp && <div className="pfc-tip" style={{ left: `${(hx / W) * 100}%`, transform: hx > W * 0.62 ? 'translateX(calc(-100% - 14px))' : 'translateX(14px)' }}>
          <div className="pfc-tip-t">{tl}</div>
          <div className="pfc-tip-r"><i style={{ background: SILVER }} /><span>Mid</span><b>{fmtCents(hp.mid)}</b></div>
          <div className="pfc-tip-r"><i style={{ background: GREEN }} /><span>Bid / Ask</span><b>{!hp.est && hp.bid != null && hp.ask != null ? `${hp.bid}¢ / ${hp.ask}¢` : '—'}</b></div>
          <div className="pfc-tip-r"><i style={{ background: '#3f3f3f' }} /><span>Spread</span><b>{!hp.est && hp.bid != null && hp.ask != null ? `${hp.ask - hp.bid}¢` : '—'}</b></div>
          <div className="pfc-tip-r"><i style={{ background: 'linear-gradient(90deg,#7fd6a4 50%,#d98a96 50%)' }} /><span>Fills</span><b>{hp.fills ? <><span className="y">{hp.yesN} Yes</span> · <span className="n">{hp.noN} No</span></> : 'none'}</b></div>
          <div className="pfc-tip-r"><i style={{ background: GOLD }} /><span>Volume</span><b>{fmtUsd(hp.yes + hp.no)}</b></div>
        </div>}
      </div>
    )
  }

  const closes = market.close_at || market.closeAt || market.expected_resolution_at
  const closeText = closes ? `Closes ${new Date(closes).toLocaleString('en-GB', { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit', timeZone: 'UTC' })} UTC` : ''
  const layer = (k, label, keyStyle) => (
    <button type="button" className={`pfc-layer${show[k] ? ' on' : ''}`} aria-pressed={show[k]} onClick={() => setShow({ ...show, [k]: !show[k] })}>
      <i className="box" /><i className="key" style={keyStyle} />{label}
    </button>
  )

  return (
    <section className="pfc" aria-label="Price and order flow chart">
      <div className="pfc-head">
        <span className="pfc-label">Implied probability{strikeLabel ? ` · ${strikeLabel}` : ''}</span>
        <div className="pfc-big">
          <strong>{head.value ?? '—'}</strong>
          {head.change != null && <span className={`pfc-chg ${head.change >= 0 ? 'up' : 'down'}`}>{head.change >= 0 ? '▲' : '▼'} {Math.abs(head.change).toFixed(1)} pts</span>}
        </div>
        <div className="pfc-sub">{head.at || FLOW_RANGES[range].label}</div>
      </div>
      <MarketStats stats={stats} />
      <div className="pfc-layers">
        {layer('mid', 'Mid', { background: SILVER, height: 2 })}
        {layer('band', 'Bid / Ask', { background: `linear-gradient(180deg,${ROSE} 0 1px,rgba(201,201,201,.12) 1px 9px,${GREEN} 9px 10px)`, height: 10 })}
        {layer('fills', 'Fills', { width: 9, height: 9, borderRadius: '50%', background: `linear-gradient(90deg,${GREEN} 50%,${ROSE} 50%)` })}
      </div>
      <div ref={wrap}>{plot}</div>
      <div className="pfc-ranges" role="tablist" aria-label="Range">
        {Object.keys(FLOW_RANGES).map((r) => <button key={r} type="button" role="tab" aria-selected={r === range} className={r === range ? 'active' : ''} onClick={() => { setRange(r); setHover(null) }}>{r === 'ALL' ? 'All' : r}</button>)}
      </div>
      <div className="pfc-foot"><span>{closeText}</span><span>Mid = halfway between best bid and best ask</span></div>
    </section>
  )
}
