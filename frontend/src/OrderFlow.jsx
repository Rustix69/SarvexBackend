import { useEffect, useRef, useState } from 'react'
import { FLOW_RANGES, flowPath, flowScales, flowSeries, flowTime, fmtUsd, timeTickValues } from './orderFlowMath'

const H = 210
const PAD = { l: 8, r: 58, t: 26, b: 24 }

// Header numbers above the price chart: Bid, Ask, Spread, Last, Volume, Fills.
export function MarketStats({ stats }) {
  const cents = (v) => (v ? `${v}¢` : '—')
  const cells = [
    ['Bid', cents(stats.bid), 'g'],
    ['Ask', cents(stats.ask), 'r'],
    ['Spread', stats.spread != null ? `${stats.spread}¢` : '—', ''],
    ['Last', cents(stats.last), ''],
    ['Volume', fmtUsd(stats.volume), ''],
    ['Fills', String(stats.fills), ''],
  ]
  return (
    <div className="of-stats">
      {cells.map(([k, v, tone]) => <div key={k}><span>{k}</span><b className={tone}>{v}</b></div>)}
    </div>
  )
}

// Yes buying above the line, No buying below it, and the running net as a gold line.
export default function OrderFlow({ ticker, getPublic }) {
  const [range, setRange] = useState('1D')
  const [state, setState] = useState({ key: '', points: [], truncated: false, error: '', at: 0 })
  const [hover, setHover] = useState(null)
  const wrap = useRef(null)
  const [W, setW] = useState(600)

  // Draw at the real pixel width so the text keeps its size in a narrow column.
  useEffect(() => {
    const el = wrap.current
    if (!el || typeof ResizeObserver === 'undefined') return undefined
    const ro = new ResizeObserver(([entry]) => setW(Math.max(280, Math.round(entry.contentRect.width))))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const key = `${ticker}:${range}`
  useEffect(() => {
    let on = true
    const load = () => getPublic(flowPath(ticker, range))
      .then((body) => { if (on) setState({ key, points: flowSeries(body), truncated: Boolean(body?.truncated), error: '', at: Date.now() }) })
      .catch((err) => { if (on) setState({ key, points: [], truncated: false, error: err?.message || 'Could not load order flow.', at: Date.now() }) })
    load()
    const timer = setInterval(load, 60_000)
    return () => { on = false; clearInterval(timer) }
  }, [ticker, range, key, getPublic])

  const loaded = state.key === key
  const points = loaded ? state.points : []
  const { barMax, netMax } = flowScales(points)
  const step = (FLOW_RANGES[range].interval === '1d' ? 86400 : { '5m': 300, '15m': 900, '1h': 3600, '4h': 14400 }[FLOW_RANGES[range].interval]) * 1000
  const now = state.at || 86400e3
  const t0 = FLOW_RANGES[range].ms ? now - FLOW_RANGES[range].ms : (points[0]?.t ?? now - 86400e3)
  const t1 = Math.max(now, (points.at(-1)?.t ?? now) + step)
  const x = (t) => PAD.l + ((t - t0) / (t1 - t0 || 1)) * (W - PAD.l - PAD.r)
  const mid = PAD.t + (H - PAD.t - PAD.b) / 2
  const half = (H - PAD.t - PAD.b) / 2 - 4
  const barW = Math.max(2, ((W - PAD.l - PAD.r) * step) / (t1 - t0 || 1) * 0.7)
  const netY = (v) => mid - (v / netMax) * half
  const linePath = points.map((p, i) => `${i ? 'L' : 'M'}${(x(p.t) + barW / 2).toFixed(1)} ${netY(p.net).toFixed(1)}`).join(' ')

  const onMove = (event) => {
    const box = wrap.current?.getBoundingClientRect()
    if (!box || !points.length) return
    const px = ((event.clientX - box.left) / box.width) * W
    let best = 0
    points.forEach((p, i) => { if (Math.abs(x(p.t) + barW / 2 - px) < Math.abs(x(points[best].t) + barW / 2 - px)) best = i })
    setHover(best)
  }
  const tip = hover != null ? points[hover] : null

  return (
    <section className="of-panel" aria-label="Order flow">
      <div className="of-head">
        <span className="of-label">Order flow · {FLOW_RANGES[range].label}</span>
        <div className="of-seg" role="tablist" aria-label="Order flow range">
          {Object.keys(FLOW_RANGES).map((r) => (
            <button key={r} type="button" role="tab" aria-selected={range === r} className={range === r ? 'on' : ''} onClick={() => { setRange(r); setHover(null) }}>{r === 'ALL' ? 'All' : r}</button>
          ))}
        </div>
      </div>
      <div className="of-plot" ref={wrap} onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
        <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Yes buying and No buying by time, with cumulative net flow">
          <text className="of-lab" x={PAD.l} y={14}>YES BUYING ▲</text>
          <line x1={W - PAD.r - 168} x2={W - PAD.r - 154} y1={11} y2={11} stroke="#c8a96a" strokeWidth="1.5" />
          <text className="of-lab" x={W - PAD.r} y={14} textAnchor="end">NET FLOW, CUMULATIVE</text>
          <text className="of-lab" x={PAD.l} y={H - PAD.b - 2}>NO BUYING ▼</text>
          <line x1={PAD.l} x2={W - PAD.r} y1={mid} y2={mid} stroke="#3f3f3f" />
          {points.map((p, i) => {
            const bx = x(p.t) + 1
            const hy = (p.yes / barMax) * half
            const hn = (p.no / barMax) * half
            const dim = hover != null && hover !== i
            return (
              <g key={p.t} opacity={dim ? 0.45 : 1}>
                <rect x={bx} y={mid - hy} width={barW} height={Math.max(0, hy)} fill="#7fd6a4" fillOpacity=".6" />
                <rect x={bx} y={mid} width={barW} height={Math.max(0, hn)} fill="#d98a96" fillOpacity=".6" />
              </g>
            )
          })}
          {points.length > 1 && <path d={linePath} fill="none" stroke="#c8a96a" strokeWidth="1.5" strokeLinejoin="round" />}
          <text className="of-axis" x={W - PAD.r + 10} y={mid - half + 4}>{fmtUsd(netMax)}</text>
          <text className="of-axis" x={W - PAD.r + 10} y={mid + 3.5}>0</text>
          <text className="of-axis" x={W - PAD.r + 10} y={mid + half + 4}>{fmtUsd(-netMax)}</text>
          {timeTickValues(t0, t1, 4).map((t, i) => (
            <text key={i} className="of-axis" x={x(t)} y={H - 4} textAnchor={i === 0 ? 'start' : i === 4 ? 'end' : 'middle'}>{flowTime(t, range)}</text>
          ))}
          {hover != null && <line x1={x(tip.t) + barW / 2} x2={x(tip.t) + barW / 2} y1={PAD.t - 4} y2={H - PAD.b} stroke="#3f3f3f" strokeDasharray="2 3" />}
        </svg>
        {tip && (
          <div className="of-tip" style={{ left: `${Math.min(70, Math.max(0, ((x(tip.t) + barW / 2) / W) * 100 - 12))}%` }}>
            <div className="of-tip-t">{flowTime(tip.t, range)}</div>
            <div><i className="y" />Yes buying <b>{fmtUsd(tip.yes)}</b></div>
            <div><i className="n" />No buying <b>{fmtUsd(tip.no)}</b></div>
            <div><i className="g" />Net, cumulative <b>{fmtUsd(tip.net)}</b></div>
            <div className="of-tip-s">{tip.fills} fill{tip.fills === 1 ? '' : 's'}</div>
          </div>
        )}
        {!points.length && <div className="of-empty">{!loaded ? 'Loading…' : state.error || 'No trades in this range'}</div>}
      </div>
      {state.truncated && <p className="of-note">Only the most recent trades in this range are shown.</p>}
    </section>
  )
}
