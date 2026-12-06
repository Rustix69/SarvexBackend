import { eventStrikes, formatImplied, impliedFromStrikes, priceToProb } from './eventImplied'

// Kalshi-style strike ladder for an event: every strike's chance, and the single value the market
// implies once the strikes are weighted together (see eventImplied.js for the maths).
export default function EventLadder({ market, markets, prices, onSelect }) {
  const strikes = eventStrikes(market, markets)
  if (strikes.length < 2) return null
  const priced = strikes.map((s) => {
    const cents = prices?.[s.market.ticker]
    return { ...s, cents: cents == null ? null : Math.max(1, Math.min(99, Math.round(Number(cents)))) }
  })
  const implied = impliedFromStrikes(priced.map((s) => ({ strike: s.strike, comparator: s.comparator, prob: priceToProb(s.cents), ticker: s.market.ticker })))
  const fmt = (v) => formatImplied(v, strikes)
  const label = (s) => `${s.comparator === 'below' ? 'Below' : 'Above'} ${s.prefix}${s.text}${s.suffix}`
  const maxProb = implied ? Math.max(...implied.buckets.map((b) => b.prob), 0.01) : 1
  const bucketLabel = (b) => (b.lo == null ? `≤ ${fmt(b.hi)}` : b.hi == null ? `> ${fmt(b.lo)}` : `${fmt(b.lo)}–${fmt(b.hi)}`)

  return (
    <section className="event-ladder" aria-label="All strikes in this event">
      <div className="event-ladder-head">
        <div>
          <span className="event-ladder-kicker">Market-implied result</span>
          <strong>{implied ? fmt(implied.expected) : '—'}</strong>
          {implied && <small>
            Median {implied.median.bound === 'below' ? '≤ ' : implied.median.bound === 'above' ? '> ' : ''}{fmt(implied.median.value)} · weighted across {strikes.length} strikes
          </small>}
        </div>
        {implied && <svg className="event-ladder-dist" viewBox={`0 0 ${implied.buckets.length * 28} 64`} role="img" aria-label="Probability of each range">
          {implied.buckets.map((b, i) => {
            const h = Math.max(1, (b.prob / maxProb) * 52)
            return <rect key={i} x={i * 28 + 4} y={56 - h} width="20" height={h} rx="2"><title>{`${bucketLabel(b)}: ${Math.round(b.prob * 100)}%`}</title></rect>
          })}
          <line x1="0" x2={implied.buckets.length * 28} y1="57" y2="57" />
        </svg>}
      </div>
      {implied?.smoothed && <p className="event-ladder-note">Some strikes were priced out of order (a higher strike above a lower one); they were averaged before weighting.</p>}
      {implied && implied.tailMass > 0.2 && <p className="event-ladder-note">{Math.round(implied.tailMass * 100)}% of the chance is outside the listed strikes, so this estimate is rough.</p>}
      {!implied && <p className="event-ladder-note">Needs prices on at least two strikes.</p>}
      <div className="event-ladder-rows">
        {priced.map((s) => {
          const active = s.market.ticker === market.ticker
          return (
            <button type="button" key={s.market.ticker} className={active ? 'event-ladder-row active' : 'event-ladder-row'} onClick={() => onSelect?.(s.market.ticker)} aria-current={active ? 'true' : undefined}>
              <span>{label(s)}</span>
              <b>{s.cents == null ? '—' : `${s.cents}%`}</b>
              <em className="yes">Yes {s.cents == null ? '—' : `${s.cents}¢`}</em>
              <em className="no">No {s.cents == null ? '—' : `${100 - s.cents}¢`}</em>
            </button>
          )
        })}
      </div>
    </section>
  )
}
