// Interactive teaching widgets for /learn. Self-contained: no API calls, no
// external chart library. All numbers are made-up teaching examples.
import { useEffect, useMemo, useState } from 'react'
import { ArrowRight, RotateCcw, Play, Check, X } from 'lucide-react'
import { money, usdc, STALL } from './lessons'

// Phones get a narrower SVG coordinate space so chart labels stay readable (~10px).
function useNarrow(query = '(max-width: 680px)') {
  const get = () => typeof window !== 'undefined' && Boolean(window.matchMedia?.(query).matches)
  const [narrow, setNarrow] = useState(get)
  useEffect(() => {
    const mq = window.matchMedia?.(query)
    if (!mq) return undefined
    const onChange = () => setNarrow(mq.matches)
    mq.addEventListener('change', onChange)
    return () => mq.removeEventListener('change', onChange)
  }, [query])
  return narrow
}

const pct = (p) => `${Math.round(p * 100)}%`
const round2 = (v) => Math.round(v * 100) / 100

function Seg({ value, onChange, items, label }) {
  return (
    <div className="learn-seg" role="radiogroup" aria-label={label}>
      {items.map((it) => (
        <button key={it.id} type="button" role="radio" aria-checked={value === it.id}
          className={`${value === it.id ? 'active' : ''} ${it.tone || ''}`} onClick={() => onChange(it.id)}>
          {it.label}
        </button>
      ))}
    </div>
  )
}

function Slider({ label, value, min, max, step, onChange, format }) {
  return (
    <label className="learn-slider">
      <span><em>{label}</em><strong>{format ? format(value) : value}</strong></span>
      <input type="range" min={min} max={max} step={step} value={value} onChange={(e) => onChange(Number(e.target.value))} />
    </label>
  )
}

function Stat({ label, value, tone }) {
  return <div className={`learn-stat ${tone || ''}`}><small>{label}</small><strong>{value}</strong></div>
}

const tone = (v) => (v > 0.0001 ? 'pos' : v < -0.0001 ? 'neg' : '')
const signed = (v) => (v > 0.0001 ? `+${money(v)}` : money(v))
const usdcSigned = (v) => (v > 0.0001 ? `+${usdc(v, 0)}` : usdc(v, 0))

/* L1 — news moves the price */
const NEWS = [
  { t: 'Fri 6 PM', ev: 'Market opens. Forecast high: about 36 °C.', p: 0.3 },
  { t: 'Fri 8 PM', ev: 'Updated forecast: a hot air mass is moving in.', p: 0.55 },
  { t: 'Fri 11 PM', ev: 'Late forecast: a sea breeze may cap the heat.', p: 0.4 },
  { t: 'Sat 9 AM', ev: 'Already 35 °C by mid-morning.', p: 0.8 },
  { t: 'Sat night', ev: 'Official high: 38.6 °C. The market ends YES.', p: 1 },
]
function NewsPrice() {
  const [step, setStep] = useState(0)
  const narrow = useNarrow()
  const shown = NEWS.slice(0, step + 1)
  const W = narrow ? 340 : 520, H = 170, px = (i) => 30 + (i * (W - 60)) / (NEWS.length - 1), py = (p) => H - 24 - p * (H - 48)
  const path = shown.map((s, i) => `${i ? 'L' : 'M'}${px(i)},${py(s.p)}`).join(' ')
  const cur = shown[shown.length - 1]
  const done = step === NEWS.length - 1
  return (
    <div className="learn-widget-body">
      <div className="learn-news-head">
        <div><small>{cur.t}</small><p>{cur.ev}</p></div>
        <Stat label={done ? 'Final' : 'Price of YES'} value={done ? 'YES · $1.00' : money(cur.p)} tone={done ? 'pos' : ''} />
      </div>
      <svg viewBox={`0 0 ${W} ${H}`} className="learn-chart" role="img" aria-label={`Price of YES now ${money(cur.p)}`}>
        {[0, 0.5, 1].map((g) => <g key={g}><line x1="24" x2={W - 10} y1={py(g)} y2={py(g)} className="grid" /><text x="0" y={py(g) + 4}>{money(g)}</text></g>)}
        <path d={path} className="line" />
        {shown.map((s, i) => <circle key={i} cx={px(i)} cy={py(s.p)} r={i === step ? 5 : 3} className={i === step ? 'dot active' : 'dot'} />)}
        {NEWS.map((s, i) => <text key={s.t} x={px(i)} y={H - 4} textAnchor="middle" className={i <= step ? 'xl on' : 'xl'}>{narrow ? s.t.replace(/ (AM|PM)$/, '') .replace('Sat night', 'Sat') : s.t}</text>)}
      </svg>
      <div className="learn-actions">
        <button type="button" className="learn-btn primary" disabled={done} onClick={() => setStep((s) => s + 1)}>Release next news <ArrowRight size={13} /></button>
        <button type="button" className="learn-btn" onClick={() => setStep(0)}><RotateCcw size={13} /> Reset</button>
      </div>
    </div>
  )
}

/* L2 — contract builder */
function ContractBuilder() {
  const [side, setSide] = useState('yes')
  const [yes, setYes] = useState(0.7)
  const [qty, setQty] = useState(10)
  const price = side === 'yes' ? yes : round2(1 - yes)
  const cost = price * qty
  const rows = [
    { o: '38 °C or more (YES wins)', win: side === 'yes' },
    { o: 'Below 38 °C (NO wins)', win: side === 'no' },
  ]
  return (
    <div className="learn-widget-body">
      <div className="learn-controls">
        <Seg label="Side" value={side} onChange={setSide} items={[{ id: 'yes', label: `Buy YES · ${money(yes)}`, tone: 'yes' }, { id: 'no', label: `Buy NO · ${money(1 - yes)}`, tone: 'no' }]} />
        <Slider label="Price of YES" value={yes} min={0.01} max={0.99} step={0.01} onChange={setYes} format={money} />
        <Slider label="Contracts" value={qty} min={1} max={100} step={1} onChange={setQty} />
      </div>
      <div className="learn-stats">
        <Stat label="You pay" value={money(cost)} />
        <Stat label="Max you get back" value={money(qty)} />
        <Stat label="YES + NO" value={money(yes + (1 - yes))} />
      </div>
      <table className="learn-table compact">
        <thead><tr><th>What happens</th><th>You get</th><th>Result</th></tr></thead>
        <tbody>{rows.map((r) => {
          const got = r.win ? qty : 0
          return <tr key={r.o}><td>{r.o}</td><td>{money(got)}</td><td className={tone(got - cost)}>{signed(got - cost)}</td></tr>
        })}</tbody>
      </table>
      <p className="learn-hint">Cheaper side → smaller loss if wrong, bigger gain if right, but less likely to win. The price already reflects that.</p>
    </div>
  )
}

/* L3 — price gauge */
function words(p) {
  if (p < 0.1) return 'Very unlikely'
  if (p < 0.4) return 'Unlikely'
  if (p <= 0.6) return 'Close to a coin flip'
  if (p <= 0.9) return 'Likely'
  return 'Very likely'
}
function PriceGauge() {
  const [p, setP] = useState(0.7)
  const a = Math.PI * (1 - p), cx = 130, cy = 120, r = 96
  const x = cx + r * Math.cos(a), y = cy - r * Math.sin(a)
  return (
    <div className="learn-widget-body learn-gauge-wrap">
      <svg viewBox="0 0 260 140" className="learn-gauge" role="img" aria-label={`${pct(p)} chance`}>
        <path d={`M${cx - r},${cy} A${r},${r} 0 0 1 ${cx + r},${cy}`} className="track" />
        <path d={`M${cx - r},${cy} A${r},${r} 0 0 1 ${x},${y}`} className="fill" />
        <circle cx={x} cy={y} r="6" className="knob" />
        <text x={cx} y={cy - 18} textAnchor="middle" className="big">{pct(p)}</text>
        <text x={cx} y={cy + 2} textAnchor="middle" className="small">chance of YES</text>
      </svg>
      <div className="learn-gauge-side">
        <Slider label="Price of YES" value={p} min={0.01} max={0.99} step={0.01} onChange={setP} format={money} />
        <div className="learn-stats">
          <Stat label="Crowd says" value={words(p)} />
          <Stat label="Price of NO ≈" value={`${money(1 - p)} · ${pct(1 - p)}`} />
        </div>
      </div>
    </div>
  )
}

/* L3 — 100 markets */
function HundredMarkets() {
  const [p, setP] = useState(0.7)
  const [run, setRun] = useState(null)
  const go = () => setRun({ p, cells: Array.from({ length: 100 }, () => Math.random() < p), key: Date.now() })
  const yes = run ? run.cells.filter(Boolean).length : 0
  return (
    <div className="learn-widget-body">
      <div className="learn-controls">
        <Slider label="Every market priced at" value={p} min={0.05} max={0.95} step={0.05} onChange={(v) => { setP(v); setRun(null) }} format={(v) => `${money(v)} (${pct(v)})`} />
        <button type="button" className="learn-btn primary" onClick={go}><Play size={13} /> {run ? 'Run again' : 'Run 100 markets'}</button>
      </div>
      <div className="learn-grid100" key={run?.key}>
        {Array.from({ length: 100 }, (_, i) => <span key={i} style={{ animationDelay: `${i * 8}ms` }} className={run ? (run.cells[i] ? 'y' : 'n') : ''} />)}
      </div>
      {run ? <p className="learn-hint"><b className="pos">{yes} ended YES</b> and <b className="neg">{100 - yes} ended NO</b>. Expected about {Math.round(run.p * 100)} YES. None of the NO results means the market was "wrong".</p>
        : <p className="learn-hint">Each square is one market. Press run to see how many end YES.</p>}
    </div>
  )
}

/* L7 — adjusting or closing a hedge */
function SellEarly() {
  const qty = STALL.exposure, entry = STALL.price, cost = qty * entry
  const [open, setOpen] = useState(true)
  const [yesNow, setYesNow] = useState(0.6)
  const sell = (yesNow - entry) * qty
  const stallRain = open ? STALL.rain : 0, stallDry = open ? STALL.dry : 0
  const rows = [
    { c: `Sell all 500 now at ${money(yesNow)}`, rain: stallRain + sell, dry: stallDry + sell, accent: true },
    { c: 'Keep the hedge', rain: stallRain + qty - cost, dry: stallDry - cost },
  ]
  return (
    <div className="learn-widget-body">
      <p className="learn-hint">Emma holds <b>500 YES</b> bought at {money(entry)} ({money(cost)}). It's Friday.</p>
      <div className="learn-controls">
        <Seg label="Stall" value={open ? 'open' : 'closed'} onChange={(v) => setOpen(v === 'open')} items={[{ id: 'open', label: 'Stall still opening' }, { id: 'closed', label: 'Market day cancelled' }]} />
        <Slider label="Price of YES right now" value={yesNow} min={0.02} max={0.98} step={0.01} onChange={setYesNow} format={money} />
      </div>
      <table className="learn-table compact">
        <thead><tr><th>Choice</th><th>Saturday total if very hot</th><th>Saturday total if mild</th></tr></thead>
        <tbody>{rows.map((r) => <tr key={r.c} className={r.accent ? 'strong' : ''}><td>{r.c}</td><td className={tone(r.rain)}>{money(r.rain)}</td><td className={tone(r.dry)}>{money(r.dry)}</td></tr>)}</tbody>
      </table>
      <p className={`learn-flag ${open ? '' : 'warn'}`}>
        {open
          ? (Math.abs(rows[1].rain - rows[1].dry) < 0.01 ? 'Keeping the hedge locks in the same total either way. Selling takes the contract gain or loss now, but brings back the heat risk.' : '')
          : 'With no stall, nothing is being protected. Keeping the contracts is now a bet on the temperature. Selling closes the bet at today\'s price.'}
      </p>
    </div>
  )
}

/* L6 — interactive order book */
const BOOK0 = { asks: [[0.74, 50], [0.72, 30], [0.71, 20]], bids: [[0.7, 40], [0.68, 60], [0.65, 100]] }
function fillAgainst(levels, qty) {
  const next = levels.map((l) => [...l]); let left = qty; const fills = []
  for (let i = next.length - 1; i >= 0 && left > 0; i--) {
    const take = Math.min(left, next[i][1]); if (!take) continue
    fills.push([next[i][0], take]); next[i][1] -= take; left -= take
  }
  return { next: next.filter((l) => l[1] > 0), fills, left }
}
function OrderBook() {
  const [book, setBook] = useState(BOOK0)
  const [mine, setMine] = useState(null)
  const [bidPx, setBidPx] = useState(0.69)
  const [log, setLog] = useState('Nobody is trading: the cheapest seller wants more than the best buyer will pay.')
  const bestAsk = book.asks[book.asks.length - 1]?.[0], bestBid = book.bids[0]?.[0]
  const buy = () => {
    const { next, fills } = fillAgainst(book.asks, 10)
    const cost = fills.reduce((s, [p, q]) => s + p * q, 0)
    setBook({ ...book, asks: next })
    setLog(`You bought 10 YES from sellers: ${fills.map(([p, q]) => `${q} @ ${money(p)}`).join(', ')}. Total ${money(cost)}.`)
  }
  const sell = () => {
    const rev = [...book.bids].reverse()
    const { next, fills } = fillAgainst(rev, 10)
    const got = fills.reduce((s, [p, q]) => s + p * q, 0)
    setBook({ ...book, bids: next.reverse() })
    setLog(`You sold 10 YES to buyers: ${fills.map(([p, q]) => `${q} @ ${money(p)}`).join(', ')}. You receive ${money(got)}.`)
  }
  const place = () => {
    if (bestAsk && bidPx >= bestAsk) { setLog(`A bid at ${money(bidPx)} would match the ask at ${money(bestAsk)} straight away, so it trades instead of waiting. Try a lower price.`); return }
    const bids = [...book.bids.filter(([p]) => p !== bidPx), [bidPx, (book.bids.find(([p]) => p === bidPx)?.[1] || 0) + 10]].sort((a, b) => b[0] - a[0])
    setBook({ ...book, bids }); setMine(bidPx)
    setLog(`Your bid for 10 at ${money(bidPx)} joined the book. It waits until a seller agrees, or you cancel.`)
  }
  const reset = () => { setBook(BOOK0); setMine(null); setLog('Book reset.') }
  const maxQ = 100
  return (
    <div className="learn-widget-body">
      <div className="learn-book">
        <div className="learn-book-head"><span>Price</span><span>Contracts</span></div>
        {book.asks.map(([p, q]) => <div key={`a${p}`} className={`learn-book-row ask ${p === bestAsk ? 'best' : ''}`}><i style={{ width: `${(q / maxQ) * 100}%` }} /><span>{money(p)}</span><span>{q}</span>{p === bestAsk ? <em>lowest ask</em> : null}</div>)}
        <div className="learn-book-spread">Spread {bestAsk && bestBid ? money(bestAsk - bestBid) : '—'}</div>
        {book.bids.map(([p, q]) => <div key={`b${p}`} className={`learn-book-row bid ${p === bestBid ? 'best' : ''} ${p === mine ? 'mine' : ''}`}><i style={{ width: `${(q / maxQ) * 100}%` }} /><span>{money(p)}</span><span>{q}</span>{p === mine ? <em>yours</em> : p === bestBid ? <em>highest bid</em> : null}</div>)}
      </div>
      <div className="learn-book-side">
        <button type="button" className="learn-btn yes" onClick={buy} disabled={!book.asks.length}>Buy 10 YES now {bestAsk ? `· ${money(bestAsk)}` : ''}</button>
        <button type="button" className="learn-btn no" onClick={sell} disabled={!book.bids.length}>Sell 10 YES now {bestBid ? `· ${money(bestBid)}` : ''}</button>
        <div className="learn-place">
          <Slider label="Your bid price" value={bidPx} min={0.6} max={0.75} step={0.01} onChange={setBidPx} format={money} />
          <button type="button" className="learn-btn" onClick={place}>Place bid for 10</button>
        </div>
        <p className="learn-log" aria-live="polite">{log}</p>
        <button type="button" className="learn-btn ghost" onClick={reset}><RotateCcw size={13} /> Reset book</button>
      </div>
    </div>
  )
}

/* L9 — spread in a liquid vs an illiquid market */
function Spread() {
  const [m, setM] = useState('liquid')
  const b = m === 'liquid' ? { bid: 0.7, ask: 0.71 } : { bid: 0.6, ask: 0.8 }
  const s = b.ask - b.bid
  const narrow = useNarrow()
  const W = narrow ? 340 : 480, x = (p) => 20 + ((p - 0.5) / 0.4) * (W - 40)
  return (
    <div className="learn-widget-body">
      <Seg label="Market" value={m} onChange={setM} items={[{ id: 'liquid', label: 'Liquid market' }, { id: 'illiquid', label: 'Illiquid market' }]} />
      <svg viewBox={`0 0 ${W} 70`} className="learn-chart spread" role="img" aria-label={`Spread ${money(s)}`}>
        <line x1="20" x2={W - 20} y1="34" y2="34" className="grid" />
        <rect x={x(b.bid)} y="24" width={Math.max(2, x(b.ask) - x(b.bid))} height="20" className="gap" />
        <circle cx={x(b.bid)} cy="34" r="6" className="bidc" /><circle cx={x(b.ask)} cy="34" r="6" className="askc" />
        <text x={x(b.bid)} y="14" textAnchor="end" className="bidt">bid {money(b.bid)}</text>
        <text x={x(b.ask)} y="14" textAnchor="start" className="askt">ask {money(b.ask)}</text>
        {(narrow ? [0.5, 0.7, 0.9] : [0.5, 0.6, 0.7, 0.8, 0.9]).map((p) => <text key={p} x={x(p)} y="64" textAnchor="middle">{money(p)}</text>)}
      </svg>
      <div className="learn-stats">
        <Stat label="Spread" value={money(s)} tone={s > 0.05 ? 'neg' : 'pos'} />
        <Stat label="Buy 10, sell straight back" value={signed(-s * 10)} tone="neg" />
      </div>
      <p className="learn-hint">{m === 'liquid' ? 'Liquid: many orders close together, so the best bid and ask sit $0.01 apart.' : 'Illiquid: few orders, far apart, so the best bid and ask sit $0.20 apart.'}</p>
    </div>
  )
}

/* L7 — slippage */
const ASKS = [[0.71, 20], [0.72, 30], [0.74, 50]]
function Slippage() {
  const [qty, setQty] = useState(60)
  const [type, setType] = useState('market')
  const res = useMemo(() => {
    let left = qty, cost = 0
    const used = ASKS.map(([p, q]) => {
      if (type === 'limit' && p > 0.71) return 0
      const t = Math.min(left, q); left -= t; cost += t * p; return t
    })
    const filled = qty - left
    return { used, filled, cost, avg: filled ? cost / filled : 0, expected: filled * 0.71 }
  }, [qty, type])
  return (
    <div className="learn-widget-body">
      <div className="learn-controls">
        <Seg label="Order type" value={type} onChange={setType} items={[{ id: 'market', label: 'Market order' }, { id: 'limit', label: 'Limit @ $0.71' }]} />
        <Slider label="Contracts to buy" value={qty} min={5} max={100} step={5} onChange={setQty} />
      </div>
      <div className="learn-ladder">
        {ASKS.map(([p, q], i) => <div key={p} className="learn-ladder-row"><span>{money(p)}</span><div><i style={{ width: `${(res.used[i] / q) * 100}%` }} /><b>{res.used[i]} of {q}</b></div></div>)}
      </div>
      <div className="learn-stats">
        <Stat label="Filled" value={`${res.filled} / ${qty}`} tone={res.filled < qty ? 'neg' : ''} />
        <Stat label="Average price" value={res.filled ? money(res.avg, 3) : '—'} />
        <Stat label="Slippage" value={money(res.cost - res.expected)} tone={res.cost - res.expected > 0.001 ? 'neg' : 'pos'} />
      </div>
      <p className="learn-hint">{type === 'limit' ? `The limit order never pays more than $0.71, so ${qty > 20 ? `${qty - 20} contracts wait unfilled` : 'it fills in full'}. No slippage, but less speed.` : 'The market order fills everything now, walking up the book to worse prices.'}</p>
    </div>
  )
}

/* L8 — lifecycle */
const LIFE_GENERIC = [
  { t: 'Trading', d: 'The market is open. Emma holds 500 YES she bought at $0.30 as her heat hedge. She can add to it or sell any time.' },
  { t: 'Trading closes', d: 'At the end time, trading stops. Positions are frozen.' },
  { t: 'Resolution', d: 'The named resolution source is checked: the weather station\'s official high was 39.1 °C. The rules say 38.0 °C or more is YES.' },
  { t: 'Settlement', d: 'Each YES contract pays $1.00. Emma receives $500, offsetting the sales the heat cost her. NO contracts pay $0.' },
  { t: 'Closed', d: 'The market is closed for good. Winnings are in Emma\'s balance; losing contracts pay nothing and are removed.' },
]
const SVX_SETTLE = [
  { t: 'Trading closes', d: 'At the time shown as \u201cTrading closes\u201d on the market page, trading stops and the order book closes. Trades after that point do not count.' },
  { t: 'Value recorded', d: 'SarvaEX\'s oracle records the official value from the market\'s settlement source. Each record notes the source it came from.' },
  { t: 'Agreement check', d: 'The result needs a minimum number of records, set by SarvaEX. If the records disagree, the result is marked disputed and nothing is paid until it is resolved.' },
  { t: 'Challenge window', d: 'If SarvaEX has set a challenge window, the result waits until that window ends before it can become final.' },
  { t: 'Result final', d: 'The result is marked final. In exceptional cases, a SarvaEX administrator can finalise a result directly, with a written justification.' },
  { t: 'Payout', d: 'Every holder is paid from the contract\'s escrow. A winning YES/NO contract pays 1.00 USDC and a losing one pays 0. Event futures pay the long (final − lower) and the short (upper − final), times the multiplier, with the final value clamped to the band. The market is then marked settled.' },
]
function Lifecycle({ steps }) {
  const LIFE = steps === 'sarvaex' ? SVX_SETTLE : LIFE_GENERIC
  const [i, setI] = useState(0)
  return (
    <div className="learn-widget-body">
      <ol className="learn-steps" style={{ gridTemplateColumns: `repeat(${LIFE.length}, minmax(0, 1fr))` }}>
        {LIFE.map((s, k) => <li key={s.t} className={k < i ? 'done' : k === i ? 'on' : ''}><button type="button" onClick={() => setI(k)}><span>{k < i ? <Check size={11} /> : k + 1}</span>{s.t}</button></li>)}
      </ol>
      <p className="learn-step-text">{LIFE[i].d}</p>
      <div className="learn-actions">
        <button type="button" className="learn-btn" disabled={!i} onClick={() => setI(i - 1)}>Back</button>
        <button type="button" className="learn-btn primary" disabled={i === LIFE.length - 1} onClick={() => setI(i + 1)}>Next step <ArrowRight size={13} /></button>
      </div>
    </div>
  )
}

/* L8 — rules vs title */
const CASES = [
  { title: 'Will Dubai\'s high reach 38 °C on Saturday?', fact: 'Thermometers at Emma\'s market read 39 °C at noon. The named station\'s official high was 37.8 °C.', rules: 'YES if the official daily high at the named weather station is 38.0 °C or more.', answer: 'NO' },
  { title: 'Will Team A win the final?', fact: 'Team A won after extra time.', rules: 'YES only if Team A wins in regular time. A win after extra time counts as NO.', answer: 'NO' },
  { title: 'Will the index close above 22,000 on Friday?', fact: 'It touched 22,150 at noon and closed at 21,980.', rules: 'YES if the official closing value published by the named source is above 22,000.', answer: 'NO' },
  { title: 'Will the report be published this month?', fact: 'It was published at 11 PM on the last day of the month, local time.', rules: 'YES if published by 23:59 local time on the last day of the month, per the named website.', answer: 'YES' },
]
function RulesVsTitle() {
  const [i, setI] = useState(0)
  const [pick, setPick] = useState(null)
  const c = CASES[i]
  return (
    <div className="learn-widget-body">
      <div className="learn-case">
        <small>Case {i + 1} of {CASES.length} · Title</small>
        <h4>{c.title}</h4>
        <p><b>What happened:</b> {c.fact}</p>
        {pick ? <div className="learn-rules"><small>The rules</small><p>{c.rules}</p><strong className={pick === c.answer ? 'pos' : 'neg'}>{pick === c.answer ? <Check size={13} /> : <X size={13} />} Resolves {c.answer}{pick === c.answer ? '. You got it.' : '. The rules decide the result.'}</strong></div> : null}
      </div>
      <div className="learn-actions">
        {!pick ? <>
          <span className="learn-hint inline">How does it resolve?</span>
          <button type="button" className="learn-btn yes" onClick={() => setPick('YES')}>YES</button>
          <button type="button" className="learn-btn no" onClick={() => setPick('NO')}>NO</button>
        </> : <button type="button" className="learn-btn primary" onClick={() => { setI((i + 1) % CASES.length); setPick(null) }}>Next case <ArrowRight size={13} /></button>}
      </div>
    </div>
  )
}

/* L1 — exposure picker */
const PEOPLE = [
  { id: 'stall', who: 'Food-stall owner', event: 'Will the city\'s high reach 38 °C on Saturday?', bad: 'YES', why: 'Extreme heat keeps customers indoors. Profit falls by about $500.' },
  { id: 'farmer', who: 'Farmer', event: 'Will monsoon rainfall be below normal this season?', bad: 'YES', why: 'A weak monsoon means a smaller harvest.' },
  { id: 'importer', who: 'Importer', event: 'Will the exchange rate be above 95 at month-end?', bad: 'YES', why: 'A weaker home currency makes imported goods cost more.' },
  { id: 'exporter', who: 'Exporter', event: 'Will the exchange rate be above 95 at month-end?', bad: 'NO', why: 'They earn more when the rate is high. If it stays below 95, income falls.' },
  { id: 'borrower', who: 'Borrower', event: 'Will the central bank raise rates at its next meeting?', bad: 'YES', why: 'A floating-rate loan gets more expensive.' },
  { id: 'delivery', who: 'Delivery business', event: 'Will fuel be above $1.10 a litre next month?', bad: 'YES', why: 'Higher fuel prices cut the margin on every delivery.' },
]
function ExposurePicker() {
  const [id, setId] = useState('stall')
  const [pick, setPick] = useState(null)
  const p = PEOPLE.find((x) => x.id === id)
  return (
    <div className="learn-widget-body">
      <div className="learn-chips">{PEOPLE.map((x) => <button key={x.id} type="button" className={id === x.id ? 'active' : ''} onClick={() => { setId(x.id); setPick(null) }}>{x.who}</button>)}</div>
      <div className="learn-case">
        <small>The event</small>
        <h4>{p.event}</h4>
        <div className="learn-impact">
          <span className={p.bad === 'YES' ? 'neg' : 'pos'}>If YES · {p.bad === 'YES' ? 'hurts' : 'helps'}</span>
          <span className={p.bad === 'NO' ? 'neg' : 'pos'}>If NO · {p.bad === 'NO' ? 'hurts' : 'helps'}</span>
        </div>
        <p>{p.why}</p>
      </div>
      <div className="learn-actions">
        <span className="learn-hint inline">Which side pays when it hurts?</span>
        {['YES', 'NO'].map((side) => <button key={side} type="button" disabled={pick !== null}
          className={`learn-btn ${side === 'YES' ? 'yes' : 'no'} ${pick && side === p.bad ? 'picked' : ''}`} onClick={() => setPick(side)}>{side}</button>)}
      </div>
      {pick ? <p className={`learn-explain ${pick === p.bad ? 'pos' : 'neg'}`}>{pick === p.bad ? <Check size={13} /> : <X size={13} />} {pick === p.bad ? 'Right.' : 'Not quite.'} {p.bad} pays $1.00 per contract exactly when the {p.who.toLowerCase()} is losing money, so it offsets the loss.</p> : null}
    </div>
  )
}

/* L4/L5 — hedge builder */
function outcome(ratio) {
  const n = Math.round(STALL.exposure * ratio), cost = n * STALL.price
  return { n, cost, rain: STALL.rain + n - cost, dry: STALL.dry - cost }
}
function HedgeBuilder({ mode = 'ratio' }) {
  const [ratio, setRatio] = useState(mode === 'simple' ? 0 : 1)
  const o = outcome(ratio)
  const avg = STALL.chance * o.rain + (1 - STALL.chance) * o.dry
  const label = ratio === 0 ? 'No hedge' : ratio < 1 ? 'Partly hedged' : ratio === 1 ? 'Fully hedged' : 'Over-hedged: partly betting on heat'
  const max = 1200, w = (v) => `${Math.max(0, (v / max) * 100)}%`
  const bars = [
    { k: 'Mild Saturday', v: o.dry, base: STALL.dry, note: ratio ? `$800 stall − ${money(o.cost, 0)} contracts` : '$800 stall' },
    { k: 'Very hot Saturday', v: o.rain, base: STALL.rain, note: ratio ? `$300 stall + ${money(o.n, 0)} payout − ${money(o.cost, 0)}` : '$300 stall' },
  ]
  return (
    <div className="learn-widget-body">
      <div className="learn-controls">
        {mode === 'simple'
          ? <Seg label="Hedge" value={ratio ? 'on' : 'off'} onChange={(v) => setRatio(v === 'on' ? 1 : 0)} items={[{ id: 'off', label: 'No hedge' }, { id: 'on', label: 'Full hedge · 500 YES', tone: 'yes' }]} />
          : <>
              <Slider label="Hedge ratio" value={ratio} min={0} max={1.5} step={0.05} onChange={setRatio} format={(v) => `${Math.round(v * 100)}% · ${Math.round(STALL.exposure * v)} YES`} />
              <div className="learn-chips"><em>Presets</em>{[0, 0.5, 1, 1.5].map((r) => <button key={r} type="button" className={ratio === r ? 'active' : ''} onClick={() => setRatio(r)}>{r * 100}%</button>)}</div>
            </>}
      </div>
      <div className="learn-hedge">
        {bars.map((b) => (
          <div key={b.k} className="learn-hedge-row">
            <small>{b.k}</small>
            <div className="bar"><i style={{ width: w(b.v) }} className={b.v > b.base + 0.5 ? 'up' : b.v < b.base - 0.5 ? 'down' : ''} /><s style={{ left: w(b.base) }} title="Without a hedge" /></div>
            <b>{money(b.v, 0)}</b>
            <em>{b.note}</em>
          </div>
        ))}
        <p className="learn-hint"><s className="legend" /> Dashed line = result without a hedge</p>
      </div>
      <div className="learn-stats">
        <Stat label="Status" value={label} tone={ratio > 1 ? 'neg' : ratio === 1 ? 'pos' : ''} />
        <Stat label="Swing between Saturdays" value={money(Math.abs(o.dry - o.rain), 0)} />
        <Stat label="Average Saturday" value={money(avg, 0)} />
      </div>
      <p className="learn-hint">The average stays {money(avg, 0)} at a fair price. What the hedge changes is the swing.</p>
    </div>
  )
}

/* L6 — what a hedge costs */
function HedgeCost() {
  const [price, setPrice] = useState(0.3)
  const [half, setHalf] = useState(0.01)
  const [fee, setFee] = useState(0.01)
  const [view, setView] = useState(0.3)
  const n = STALL.exposure
  const paid = n * (price + half + fee)
  const locked = STALL.dry - paid
  const unhedgedAvg = view * STALL.rain + (1 - view) * STALL.dry
  const parts = [
    { k: 'Fees', v: n * fee },
    { k: 'Spread (buying above the middle)', v: n * half },
    { k: 'Price vs your view of the chance', v: n * (price - view) },
  ]
  const total = unhedgedAvg - locked
  return (
    <div className="learn-widget-body">
      <div className="learn-controls">
        <Slider label="Market price of YES (middle)" value={price} min={0.1} max={0.6} step={0.01} onChange={setPrice} format={money} />
        <Slider label="Your own estimate of a very hot day" value={view} min={0.1} max={0.6} step={0.01} onChange={setView} format={(v) => `${Math.round(v * 100)}%`} />
        <div className="learn-chips"><em>Example fee</em>{[0, 0.01, 0.02].map((f) => <button key={f} type="button" className={fee === f ? 'active' : ''} onClick={() => setFee(f)}>{f ? money(f) : 'None'}</button>)}
          <em style={{ marginLeft: 12 }}>Ask above middle</em>{[0, 0.01, 0.03].map((f) => <button key={f} type="button" className={half === f ? 'active' : ''} onClick={() => setHalf(f)}>{f ? money(f) : 'None'}</button>)}</div>
      </div>
      <div className="learn-stats">
        <Stat label="Hedged: every Saturday" value={money(locked, 0)} />
        <Stat label="Unhedged: your average" value={money(unhedgedAvg, 0)} />
        <Stat label="Price of predictability" value={signed(-total)} tone={total > 0.5 ? 'neg' : total < -0.5 ? 'pos' : ''} />
      </div>
      <table className="learn-table compact">
        <tbody>{parts.map((p) => <tr key={p.k}><td>{p.k}</td><td className={p.v > 0.005 ? 'neg' : p.v < -0.005 ? 'pos' : ''}>{p.v > 0.005 ? `−${money(p.v, 0)}` : p.v < -0.005 ? `+${money(-p.v, 0)}` : money(0, 0)}</td></tr>)}</tbody>
      </table>
      <p className="learn-hint">{total < -0.5 ? `At your estimate, the hedge raises Emma\'s average Saturday by ${money(-total, 0)}, because you think a very hot day is more likely than the market does.` : total > 0.5 ? `At your estimate, the hedge lowers Emma\'s average Saturday by ${money(total, 0)}. In return, her result no longer swings.` : 'At your estimate, the hedge costs nothing beyond fees and spread.'}</p>
    </div>
  )
}

/* L11 — basis risk grid */
function BasisGrid() {
  const [cell, setCell] = useState('rr')
  const c = STALL.exposure * STALL.price
  const CELLS = {
    rr: { v: STALL.rain + STALL.exposure - c, t: 'Hedge worked', d: 'Very hot at both. The contracts paid $500 and offset the lost sales.', tone: 'pos' },
    rd: { v: STALL.rain - c, t: 'Hedge missed: worst case', d: 'It was very hot at the stall but the station\'s high stayed under 38 °C. Contracts paid nothing. Emma has the lost sales and the contract cost.', tone: 'neg' },
    dr: { v: STALL.dry + STALL.exposure - c, t: 'Windfall', d: 'The station hit 38 °C, but a sea breeze kept the stall comfortable. The contracts paid even though she lost nothing. A payout with no loss to offset.', tone: 'gold' },
    dd: { v: STALL.dry - c, t: 'Worked as planned', d: 'Mild at both. Contracts expired; their cost was the price of protection.', tone: '' },
  }
  const sel = CELLS[cell]
  const btn = (k, label) => <button type="button" className={`${cell === k ? 'active' : ''} ${CELLS[k].tone}`} onClick={() => setCell(k)}><small>{label}</small><strong>{money(CELLS[k].v, 0)}</strong></button>
  return (
    <div className="learn-widget-body">
      <div className="learn-basis">
        <span />
        <span className="col">Station: 38 °C+ (YES)</span>
        <span className="col">Station: below 38 °C (NO)</span>
        <span className="row">Very hot at stall</span>
        {btn('rr', 'Both very hot')}{btn('rd', 'Stall only')}
        <span className="row">Mild at stall</span>
        {btn('dr', 'Station only')}{btn('dd', 'Both mild')}
      </div>
      <div className={`learn-basis-out ${sel.tone}`}><strong>{sel.t} · {money(sel.v, 0)}</strong><p>{sel.d}</p></div>
      <p className="learn-hint">Fully hedged: 500 YES at {money(STALL.price)}. The two diagonal cells are the hedge working. The other two are basis risk.</p>
    </div>
  )
}

/* L12/L13 — event future vs YES vs combo (illustrative numbers from the lesson) */
const FH = { base: 4.0, perPoint: 1000, lo: 3.5, hi: 4.5, futQty: 10, futMult: 100, yesStrike: 4.25, yesQty: 250, yesPx: 0.35, tailStrike: 4.5, tailQty: 250, tailPx: 0.08 }
function hedgeResult(mode, r) {
  const clampR = Math.min(FH.hi, Math.max(FH.lo, r))
  const fut = (clampR - FH.base) * FH.futMult * FH.futQty
  const yes = (r > FH.yesStrike + 1e-9 ? FH.yesQty : 0) - FH.yesQty * FH.yesPx
  const tail = (r > FH.tailStrike + 1e-9 ? FH.tailQty : 0) - FH.tailQty * FH.tailPx
  return mode === 'none' ? 0 : mode === 'yes' ? yes : mode === 'future' ? fut : fut + tail
}
function FuturesHedge({ initial = 'future' }) {
  const [mode, setMode] = useState(initial)
  const [r, setR] = useState(4.75)
  const cost = (r - FH.base) * FH.perPoint
  const hedge = hedgeResult(mode, r)
  const net = hedge - cost
  const narrow = useNarrow()
  const W = narrow ? 360 : 560, H = narrow ? 210 : 190, x0 = 3.25, x1 = 5.0, X = (v) => 40 + ((v - x0) / (x1 - x0)) * (W - 80), Y = (v) => 95 - v / 12
  const xs = []; for (let v = x0; v <= x1 + 1e-9; v += 0.01) xs.push(Math.round(v * 100) / 100)
  const path = (fn) => xs.map((v, i) => `${i ? 'L' : 'M'}${X(v).toFixed(1)},${Y(fn(v)).toFixed(1)}`).join(' ')
  const lockedFut = (FH.base - FH.lo) * FH.futMult * FH.futQty
  const desc = {
    none: 'No hedge: every rise costs Dev more interest.',
    yes: `250 YES on "above ${FH.yesStrike.toFixed(2)}%" at ${usdc(FH.yesPx)}: pays 250 USDC if the rate ends above ${FH.yesStrike.toFixed(2)}%, whatever the size of the rise. The payout is fixed.`,
    future: `10 long event futures at ${FH.base.toFixed(2)}%: gains 250 USDC per 25 bp, matching his cost, until the band's cap at ${FH.hi.toFixed(2)}%.`,
    combo: `10 long futures + 250 YES on "above ${FH.tailStrike.toFixed(2)}%" at ${usdc(FH.tailPx)}: the YES pays when the rate jumps past the band.`,
  }
  return (
    <div className="learn-widget-body">
      <Seg label="Hedge" value={mode} onChange={setMode} items={[{ id: 'none', label: 'No hedge' }, { id: 'yes', label: 'YES contract' }, { id: 'future', label: 'Event future', tone: 'yes' }, { id: 'combo', label: 'Future + YES above band', tone: 'yes' }]} />
      <Slider label="Final policy rate" value={r} min={x0} max={x1} step={0.05} onChange={setR} format={(v) => `${v.toFixed(2)}% (${v >= FH.base ? '+' : '−'}${Math.round(Math.abs(v - FH.base) * 100)} bp)`} />
      <svg viewBox={`0 0 ${W} ${H}`} className="learn-chart fh" role="img" aria-label={`Net effect ${usdc(net, 0)} at ${r.toFixed(2)}%`}>
        <rect x={X(FH.lo)} y="8" width={X(FH.hi) - X(FH.lo)} height={H - 34} className="band" />
        <text x={(X(FH.lo) + X(FH.hi)) / 2} y="20" textAnchor="middle" className="bandt">band {FH.lo.toFixed(2)}–{FH.hi.toFixed(2)}%</text>
        {[-750, 0, 750].map((g) => <g key={g}><line x1="40" x2={W - 20} y1={Y(g)} y2={Y(g)} className={g ? 'grid' : 'zero'} /><text x="0" y={Y(g) + 3}>{g > 0 ? '+' : ''}{g}</text></g>)}
        <path d={path((v) => -(v - FH.base) * FH.perPoint)} className="unhedged" />
        {mode !== 'none' ? <path d={path((v) => hedgeResult(mode, v) - (v - FH.base) * FH.perPoint)} className="line" /> : null}
        <line x1={X(r)} x2={X(r)} y1="8" y2={H - 26} className="cursor" />
        <circle cx={X(r)} cy={Y(net)} r="5" className={net < -1 ? 'dot neg' : 'dot pos'} />
        {(narrow ? [3.5, 4.5] : [3.5, 4.0, 4.5, 5.0]).map((v) => <text key={v} x={X(v)} y={H - 8} textAnchor="middle">{v.toFixed(2)}%</text>)}
      </svg>
      <p className="learn-hint"><s className="legend dim" /> Dev unhedged &nbsp; <s className="legend solid" /> Dev with this hedge. Net effect in USDC vs a 4.00% rate.</p>
      <div className="learn-stats">
        <Stat label="Extra interest" value={usdcSigned(-cost)} tone={tone(-cost)} />
        <Stat label="Hedge result" value={usdcSigned(hedge)} tone={tone(hedge)} />
        <Stat label="Net effect" value={usdcSigned(net)} tone={Math.abs(net) < 1 ? '' : tone(net)} />
      </div>
      <p className="learn-hint">{desc[mode]}{mode === 'future' || mode === 'combo' ? ` Locked to open the futures: ${usdc(lockedFut, 0)}.` : ''}</p>
    </div>
  )
}

export const WIDGETS = {
  'futures-hedge': FuturesHedge,
  'exposure-picker': ExposurePicker,
  'hedge-builder': HedgeBuilder,
  'hedge-cost': HedgeCost,
  'basis-grid': BasisGrid,
  'news-price': NewsPrice,
  'contract-builder': ContractBuilder,
  'price-gauge': PriceGauge,
  'hundred-markets': HundredMarkets,
  'sell-early': SellEarly,
  'order-book': OrderBook,
  spread: Spread,
  slippage: Slippage,
  lifecycle: Lifecycle,
  'rules-vs-title': RulesVsTitle,
}

