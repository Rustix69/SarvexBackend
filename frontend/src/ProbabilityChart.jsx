import { useEffect, useId, useRef, useState } from 'react'
import { eventStrikes, formatImplied, impliedFromStrikes, impliedHistory, niceTicks, priceToProb } from './eventImplied'
import { monotonePath, nearestPoint, pickStrikes, seriesCurve, strikeSeries, timeTicks, valueAt } from './probChartMath'

// Kalshi-style probability chart with three views:
//  - Implied: the event's market-implied result over time (every strike weighted together); for a single
//    contract, its chance.
//  - Strikes: one line per strike (the five closest to a coin flip), each strike's chance over time.
//  - Series: one point per event of the series at its resolution date, realized results as a solid line and
//    market-implied values of open events as a dashed line, with a "Today" marker.
const RANGES = {
  '1D': { interval: '15m', ms: 86_400_000, limit: 96 },
  '1W': { interval: '1h', ms: 7 * 86_400_000, limit: 168 },
  '1M': { interval: '4h', ms: 30 * 86_400_000, limit: 180 },
  ALL: { interval: '1d', ms: Infinity, limit: 1000 },
}
const COLORS = ['#7fd6a4', '#c8a96a', '#c9c9c9', '#8fb0cf', '#d98a96']
const REALIZED = '#c8a96a'
const REFRESH_MS = 60_000
const H = 330, PAD = { l: 8, r: 70, t: 22, b: 28 }
const SILVER = '#c9c9c9'

const enc = encodeURIComponent
const fullDate = (t) => new Date(t).toLocaleString([], { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' })
const monthYear = (t) => new Date(t).toLocaleDateString('en-GB', { month: 'short', year: 'numeric', timeZone: 'UTC' })

function Plot({ series, yLo, yHi, yFmt, t0, t1, today, hoverMode = 'step', titleAt, xTickMax = 7 }) {
  const gid = useId().replace(/:/g, '')
  const [hover, setHover] = useState(null)
  // Draw at the panel's real pixel width so the labels stay 10px instead of shrinking with the panel.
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
  const x = (t) => PAD.l + ((t - t0) / Math.max(1, t1 - t0)) * (W - PAD.l - PAD.r)
  const y = (v) => PAD.t + (1 - (v - yLo) / Math.max(1e-9, yHi - yLo)) * (H - PAD.t - PAD.b)
  const visible = series.filter((s) => s.points.length)
  const onMove = (e) => {
    const box = e.currentTarget.getBoundingClientRect()
    const px = ((e.clientX - box.left) / box.width) * W
    const t = Math.min(t1, Math.max(t0, t0 + ((px - PAD.l) / (W - PAD.l - PAD.r)) * (t1 - t0)))
    let rows
    if (hoverMode === 'nearest') {
      const near = visible.map((s) => { const p = nearestPoint(s.points, t); return p && { s, ...p } }).filter(Boolean)
      if (!near.length) { setHover(null); return }
      const best = near.reduce((a, b) => (Math.abs(b.t - t) < Math.abs(a.t - t) ? b : a))
      rows = near.filter((r) => r.t === best.t)
      setHover({ t: best.t, rows })
      return
    }
    rows = visible.map((s) => { const v = valueAt(s.points, t); return v == null ? null : { s, t, v } }).filter(Boolean)
    setHover(rows.length ? { t, rows } : null)
  }
  const yTicks = niceTicks(yLo, yHi)
  const xTicks = timeTicks(t0, t1, xTickMax)
  const hx = hover ? x(hover.t) : 0
  return (
    <div className="prob-plot" ref={wrap}>
      <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Probability chart" onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
        <defs>
          {visible.filter((s) => s.area).map((s) => (
            <linearGradient key={s.id} id={`${gid}-${s.id}`} x1="0" x2="0" y1="0" y2="1">
              <stop offset="0%" stopColor={s.color} stopOpacity="0.16" />
              <stop offset="100%" stopColor={s.color} stopOpacity="0" />
            </linearGradient>
          ))}
        </defs>
        {yTicks.map((v) => <g key={v}>
          <line className="grid" x1={PAD.l} x2={W - PAD.r} y1={y(v)} y2={y(v)} />
          <text className="axis" x={W - PAD.r + 10} y={y(v) + 3.5}>{yFmt(v)}</text>
        </g>)}
        {xTicks.map((k) => <text key={k.t} className="axis" x={x(k.t)} y={H - 8} textAnchor={x(k.t) < PAD.l + 24 ? 'start' : 'middle'}>{k.label}</text>)}
        {today != null && today >= t0 && today <= t1 && <g>
          <line className="today" x1={x(today)} x2={x(today)} y1={PAD.t - 6} y2={H - PAD.b} />
          <text className="today-label" x={x(today) + 6} y={PAD.t + 4}>TODAY</text>
        </g>}
        {visible.map((s) => {
          const pts = s.points.map((p) => ({ x: x(p.t), y: y(p.v) }))
          const line = monotonePath(pts)
          return <g key={s.id}>
            {s.area && pts.length > 1 && <path d={`${line} L${pts.at(-1).x} ${H - PAD.b} L${pts[0].x} ${H - PAD.b} Z`} fill={`url(#${gid}-${s.id})`} />}
            <path d={line} fill="none" stroke={s.color} strokeWidth={s.width || 1.75} strokeDasharray={s.dashed ? '5 4' : undefined} strokeLinejoin="round" strokeLinecap="round" />
            {s.marker === 'square' && pts.slice(s.skipFirstMarker ? 1 : 0).map((p, i) => <rect key={i} x={p.x - 4} y={p.y - 4} width="8" height="8" fill="#0d0d0d" stroke={s.color} strokeWidth="1.5" />)}
            {s.endLabel && pts.length > 0 && <g>
              <circle cx={pts.at(-1).x} cy={pts.at(-1).y} r="7" fill="none" stroke={s.color} strokeOpacity=".35" />
              <circle cx={pts.at(-1).x} cy={pts.at(-1).y} r="3.5" fill={s.color} />
            </g>}
          </g>
        })}
        {hover && <g>
          <line className="cursor" x1={hx} x2={hx} y1={PAD.t} y2={H - PAD.b} />
          {hover.rows.map((r) => <circle key={r.s.id} cx={x(r.t)} cy={y(r.v)} r="4" fill={r.s.color} stroke="#0d0d0d" strokeWidth="2" />)}
        </g>}
        <text className="watermark" x={W - PAD.r - 6} y={PAD.t + 14} textAnchor="end">SarvaEX</text>
      </svg>
      {hover && <div className="prob-tip" style={{ left: `${(hx / W) * 100}%`, transform: hx > W * 0.6 ? 'translateX(calc(-100% - 12px))' : 'translateX(12px)' }}>
        <div className="prob-tip-title">{titleAt(hover.t)}</div>
        {hover.rows.map((r) => <div key={r.s.id} className="prob-tip-row"><i style={{ background: r.s.color }} /><span>{r.label || r.s.name}</span><b>{yFmt(r.v)}</b></div>)}
      </div>}
    </div>
  )
}

export default function ProbabilityChart({ market, markets, prices, getPublic }) {
  const ladder = eventStrikes(market, markets).map((s) => {
    const p = prices?.[s.market.ticker]
    return { ...s, cents: p == null ? null : Math.max(1, Math.min(99, Math.round(Number(p)))) }
  })
  const multi = ladder.length >= 2
  // Events without two parseable strikes still get the Strikes tab: it shows this contract's own line.
  const own = multi ? ladder : [{ market, strike: 0, comparator: 'above', text: '', prefix: '', suffix: '', cents: (() => { const p = prices?.[market.ticker]; return p == null ? null : Math.max(1, Math.min(99, Math.round(Number(p)))) })() }]
  const strikeName = (s) => (multi ? `${s.comparator === 'below' ? 'Below' : 'Above'} ${s.prefix}${s.text}${s.suffix}` : 'Yes')
  const series = market.series_ticker || market.seriesTicker || ''
  // XLSX-* series are catalogue buckets of unrelated contracts, not a recurring series with a history.
  const recurring = Boolean(series) && !/^XLSX-/.test(series)
  const [view, setView] = useState('implied')
  const [range, setRange] = useState('1M')
  const [hidden, setHidden] = useState([])
  const [hist, setHist] = useState({ key: '', candles: {}, at: 0 })
  const [curve, setCurve] = useState({ key: '', events: [], resolutions: {}, at: 0, error: '' })

  // Price history of every strike in the event (or of this contract alone).
  const tickers = multi ? ladder.map((s) => s.market.ticker) : [market.ticker]
  const histKey = `${range}:${tickers.join('|')}`
  useEffect(() => {
    if (view === 'curve') return undefined
    let on = true
    const { interval, limit } = RANGES[range]
    const list = histKey.slice(histKey.indexOf(':') + 1).split('|')
    const load = () => Promise.all(list.map((t) => getPublic(`/v1/markets/${enc(t)}/candles?interval=${interval}&limit=${limit}`)
      .then((b) => [t, b?.candles || []]).catch(() => [t, []])))
      .then((pairs) => { if (on) setHist({ key: histKey, candles: Object.fromEntries(pairs), at: Date.now() }) })
    load()
    const timer = setInterval(load, REFRESH_MS)
    return () => { on = false; clearInterval(timer) }
  }, [view, histKey, range, getPublic])

  // The series' events and, for the ones already due, their results.
  useEffect(() => {
    if (view !== 'curve' || !recurring) return undefined
    let on = true
    const load = async () => {
      try {
        const body = await getPublic(`/v1/events?series_ticker=${enc(series)}&limit=100`)
        const events = body?.events || []
        const now = Date.now()
        const due = events.filter((e) => Date.parse(e.expected_resolution_at) <= now).slice(-40)
        const pairs = await Promise.all(due.map((e) => getPublic(`/v1/events/${enc(e.event_ticker)}/resolution`).then((r) => [e.event_ticker, r]).catch(() => [e.event_ticker, null])))
        if (on) setCurve({ key: series, events, resolutions: Object.fromEntries(pairs.filter(([, r]) => r)), at: now, error: '' })
      } catch (err) {
        if (on) setCurve({ key: series, events: [], resolutions: {}, at: Date.now(), error: err?.message || 'Could not load the series.' })
      }
    }
    load()
    const timer = setInterval(load, 5 * REFRESH_MS)
    return () => { on = false; clearInterval(timer) }
  }, [view, series, recurring, getPublic])

  // As in the design: three decimals in the header, two on the axis and in the median / tooltips.
  const fmt = (v) => (multi ? formatImplied(v, ladder, 3) : `${Math.round(v)}%`)
  const fmt2 = (v) => (multi ? formatImplied(v, ladder, 2) : `${Math.round(v)}%`)
  const pct = (v) => `${Math.round(v)}%`
  const now = hist.at || curve.at || 0
  const views = [['implied', 'Implied'], ['strikes', 'Strikes'], ['curve', 'Series']]

  // Live read of the whole ladder, used for the header's median and as the value before any history exists.
  const nowImplied = multi ? impliedFromStrikes(ladder.map((s) => ({ strike: s.strike, comparator: s.comparator, prob: priceToProb(s.cents), ticker: s.market.ticker }))) : null
  let body, headValue = null, headChg = null, headSub = '', legend
  if (view === 'curve') {
    // Open strikes of every event in this series, priced now.
    const ladders = {}
    for (const m of markets) {
      if ((m.series_ticker || m.seriesTicker) !== series) continue
      const ev = m.event_ticker || m.eventTicker
      if (!ev || ladders[ev]) continue
      ladders[ev] = eventStrikes(m, markets).map((s) => ({ strike: s.strike, text: s.text, prefix: s.prefix, suffix: s.suffix, comparator: s.comparator, cents: prices?.[s.market.ticker] }))
    }
    const unitStrikes = ladder.length ? ladder : Object.values(ladders).flat()
    const cfmt = (v) => (unitStrikes.length ? formatImplied(v, unitStrikes, 2) : v.toFixed(2))
    const cfmt3 = (v) => (unitStrikes.length ? formatImplied(v, unitStrikes, 3) : v.toFixed(3))
    const c = seriesCurve(curve.events, curve.resolutions, ladders)
    const realized = c.realized.map((p) => ({ t: p.t, v: p.v, label: 'Realized', title: p.event.title || p.event.event_ticker }))
    const implied = c.implied.map((p) => ({ t: p.t, v: p.v, label: `${p.event.title || p.event.event_ticker} · implied`, title: p.event.title || p.event.event_ticker }))
    // The dashed line starts where the realized line ends, as on Kalshi.
    const joined = realized.length > 0 && implied.length > 0
    const all = [...realized, ...implied]
    if (!recurring) body = <div className="prob-chart-empty">This contract isn't part of a recurring series, so there is no series history to show yet.</div>
    else if (curve.key !== series) body = <div className="prob-chart-empty">Loading the series…</div>
    else if (curve.error) body = <div className="prob-chart-empty">{curve.error}</div>
    else if (all.length < 2) body = <div className="prob-chart-empty">This series needs at least two events with a result or open strikes.</div>
    else {
      const vs = all.map((p) => p.v)
      const pad = Math.max((Math.max(...vs) - Math.min(...vs)) * 0.2, Math.abs(Math.max(...vs)) * 0.05 || 0.1)
      const ts = all.map((p) => p.t)
      const span = Math.max(...ts) - Math.min(...ts) || 86_400_000
      body = <Plot
        series={[
          { id: 'realized', name: 'Realized', color: REALIZED, points: realized, width: 2 },
          { id: 'implied', name: 'Market-implied', color: SILVER, points: joined ? [realized.at(-1), ...implied] : implied, dashed: true, marker: 'square', skipFirstMarker: joined },
        ]}
        yLo={Math.max(0, Math.min(...vs) - pad)} yHi={Math.max(...vs) + pad} yFmt={cfmt}
        t0={Math.min(...ts) - span * 0.03} t1={Math.max(...ts) + span * 0.03} today={curve.at} hoverMode="nearest" titleAt={monthYear} xTickMax={10}
      />
      const next = implied[0]
      headValue = next ? cfmt3(next.v) : cfmt3(realized.at(-1).v)
      headSub = next ? `Next: ${next.title} · ${implied.length} future event${implied.length === 1 ? '' : 's'} priced` : 'Latest result'
    }
    legend = <div className="prob-legend">
      <span><i className="line" style={{ background: REALIZED }} />Realized</span>
      <span><i className="square" style={{ borderColor: SILVER }} />Market-implied, per event</span>
      <span><i className="dash" />Today</span>
    </div>
  } else {
    const loaded = hist.key === histKey
    const since = now - RANGES[range].ms
    // Keep the last point before the range so lines start at the left edge.
    const clip = (pts) => {
      const i = pts.findIndex((p) => p.t >= since)
      return i > 0 ? [{ ...pts[i - 1], t: since }, ...pts.slice(i)] : i === 0 ? pts : pts.slice(-1)
    }
    if (view === 'strikes') {
      const picked = pickStrikes(own)
      const lines = strikeSeries(picked.map((s) => s.market.ticker), hist.candles, Object.fromEntries(picked.map((s) => [s.market.ticker, s.cents])), now)
      const all = picked.map((s, i) => ({ id: s.market.ticker, name: strikeName(s), color: COLORS[i % COLORS.length], points: clip(lines[s.market.ticker] || []), cents: s.cents, endLabel: true, width: 1.5 }))
      const shown = all.filter((s) => !hidden.includes(s.id))
      const ts = shown.flatMap((s) => s.points.map((p) => p.t))
      body = !loaded ? <div className="prob-chart-empty">Loading…</div>
        : ts.length < 2 ? <div className="prob-chart-empty">Not enough trades yet to draw this chart.</div>
        : <Plot series={shown} yLo={0} yHi={100} yFmt={pct} t0={Math.min(...ts)} t1={now} titleAt={fullDate} />
      legend = <div className="prob-legend">{all.map((s) => (
        <button key={s.id} type="button" className={hidden.includes(s.id) ? 'off' : ''} aria-pressed={!hidden.includes(s.id)}
          onClick={() => setHidden(hidden.includes(s.id) ? hidden.filter((h) => h !== s.id) : [...hidden, s.id])}>
          <i className="line" style={{ background: s.color }} />{s.name} <b>{s.cents == null ? '—' : `${s.cents}%`}</b>
        </button>
      ))}</div>
      headSub = multi ? `The ${all.length === 5 ? 'five' : all.length} strikes closest to 50%. Click a strike to hide it.` : "This contract's chance of Yes"
    } else {
      const strikeList = multi ? ladder.map((s) => ({ ticker: s.market.ticker, strike: s.strike, comparator: s.comparator })) : [{ ticker: market.ticker, strike: 0, comparator: 'above' }]
      const nowPrices = Object.fromEntries(strikeList.map((s) => [s.ticker, prices?.[s.ticker]]))
      const pts = loaded ? clip(impliedHistory(strikeList, hist.candles, nowPrices, now).map((p) => ({ t: p.t, v: p.value }))) : []
      if (!loaded) body = <div className="prob-chart-empty">Loading…</div>
      else if (pts.length < 2) {
        body = <div className="prob-chart-empty">Not enough trades yet to draw this chart.</div>
        if (!multi && own[0].cents != null) headValue = `${own[0].cents}%`
        if (multi && nowImplied) headValue = fmt(nowImplied.expected)
      }
      else {
        const vs = pts.map((p) => p.v)
        let lo = multi ? Math.min(...vs) : 0, hi = multi ? Math.max(...vs) : 100
        if (multi) { const pad = Math.max((hi - lo) * 0.25, (ladder[1].strike - ladder[0].strike) / 2 || 0.01); lo -= pad; hi += pad }
        body = <Plot series={[{ id: 'implied', name: multi ? 'Market-implied' : 'Chance', color: SILVER, points: pts, area: true, endLabel: true, width: 1.75 }]}
          yLo={lo} yHi={hi} yFmt={fmt2} t0={pts[0].t} t1={now} titleAt={fullDate} />
        const change = pts.at(-1).v - pts[0].v
        headValue = fmt(pts.at(-1).v)
        headChg = { up: change >= 0, text: `${change >= 0 ? '▲' : '▼'} ${multi ? Math.abs(change).toFixed(3) : Math.abs(Math.round(change))} pts` }
      }
      headSub = multi ? `Median ${nowImplied?.median ? fmt2(nowImplied.median.value) : '—'} · ${ladder.length} strikes weighted by price` : "This contract's chance of Yes"
      legend = <div className="prob-legend"><span><i className="line" style={{ background: SILVER }} />Market-implied result</span></div>
    }
  }

  return (
    <div className="prob-chart">
      <div className="prob-chart-head">
        <div>
          <span className="prob-chart-kicker">{view === 'curve' ? 'Realized and market-implied' : view === 'strikes' ? 'Chance by strike' : 'Market-implied result'}</span>
          <div className="prob-big">
            <strong>{view === 'strikes' ? '' : headValue ?? '—'}</strong>
            {headChg && <span className={`prob-chg ${headChg.up ? 'up' : 'down'}`}>{headChg.text}</span>}
          </div>
          <div className="prob-sub">{headSub}</div>
        </div>
        <div className="prob-chart-controls">
          {views.length > 1 && <div className="prob-seg" role="tablist" aria-label="Chart view">
            {views.map(([id, name]) => <button key={id} type="button" role="tab" aria-selected={view === id} className={view === id ? 'active' : ''} onClick={() => setView(id)}>{name}</button>)}
          </div>}
        </div>
      </div>
      {legend}
      {body}
      <div className="prob-chart-ranges" role="tablist" aria-label="Time range" style={view === 'curve' ? { visibility: 'hidden' } : undefined}>
        {Object.keys(RANGES).map((r) => <button key={r} type="button" role="tab" aria-selected={r === range} className={r === range ? 'active' : ''} onClick={() => setRange(r)}>{r === 'ALL' ? 'All' : r}</button>)}
      </div>
      <div className="prob-foot">
        <details>
          <summary>How is this calculated? +</summary>
          <div className="prob-how">Each strike's Yes price is the chance the result ends above that strike. The chance of each range between two strikes is the difference of their prices; the result is the chance-weighted average of the ranges' middle values (outer ranges sit half a step beyond the ladder). Strikes priced out of order are averaged first. Example: <code>3.00 / 3.25 / 3.50</code> at <code>66¢ / 46¢ / 30¢</code> → <code>3.23%</code>.</div>
        </details>
        <span>{multi ? `${ladder.length} strikes · ` : ''}updated just now</span>
      </div>
    </div>
  )
}
