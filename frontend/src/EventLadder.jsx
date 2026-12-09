import { eventStrikes } from './eventImplied'

// Strike ladder for an event: every strike's chance with its Yes and No price (see the probability chart design).
export default function EventLadder({ market, markets, prices, onSelect }) {
  const all = eventStrikes(market, markets)
  // With fewer than two parseable strikes the ladder is just this contract's own row.
  const single = all.length < 2
  const strikes = single ? [all.find((s) => s.market.ticker === market.ticker) || { market, strike: 0, comparator: null, text: '', prefix: '', suffix: '' }] : all
  const priced = strikes.map((s) => {
    const cents = prices?.[s.market.ticker]
    return { ...s, cents: cents == null ? null : Math.max(1, Math.min(99, Math.round(Number(cents)))) }
  })
  const label = (s) => !s.comparator ? 'This contract' : `${s.comparator === 'below' ? 'Below' : 'Above'} ${s.prefix}${s.text}${s.suffix}`

  return (
    <section className="event-ladder" aria-label="All strikes in this event">
      <div className="event-ladder-head">
        <h3>Strikes</h3>
        <span>Chance · Yes · No</span>
      </div>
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
