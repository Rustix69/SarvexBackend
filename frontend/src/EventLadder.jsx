import { useEffect, useState } from 'react'
import { eventStrikes } from './eventImplied'

// The order book for one strike, loaded only while its row is open and refreshed every few seconds.
function StrikeBook({ market, active, liveBook, getPublic, renderBook, onTrade }) {
  const [fetched, setFetched] = useState(null)
  const ticker = market.ticker
  useEffect(() => {
    if (active || !getPublic) return undefined
    let on = true
    const load = () => getPublic(`/v1/markets/${ticker}/orderbook?depth=8`).then((b) => { if (on) setFetched({ ticker, book: b }) }).catch(() => {})
    load()
    const id = setInterval(load, 5000)
    return () => { on = false; clearInterval(id) }
  }, [ticker, active, getPublic])
  const book = active ? liveBook : (fetched?.ticker === ticker ? fetched.book : null)
  return (
    <div className="strike-book">
      {!active && (
        <div className="strike-book-bar">
          <span>{ticker}</span>
          <button type="button" onClick={onTrade}>Trade this strike →</button>
        </div>
      )}
      {book ? renderBook(market, book, active) : <div className="strike-book-wait">Loading order book…</div>}
    </div>
  )
}

// Strike ladder for an event: every strike's chance with its Yes and No price. Each row opens its own order book underneath.
export default function EventLadder({ market, markets, prices, onSelect, getPublic, liveBook, renderBook }) {
  const [openTicker, setOpenTicker] = useState(null)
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
          const ticker = s.market.ticker
          const active = ticker === market.ticker
          const open = renderBook && openTicker === ticker
          return (
            <div key={ticker} className={open ? 'event-ladder-item open' : 'event-ladder-item'}>
              <button type="button" className={active ? 'event-ladder-row active' : 'event-ladder-row'} onClick={() => (renderBook ? setOpenTicker(open ? null : ticker) : onSelect?.(ticker))} aria-expanded={renderBook ? Boolean(open) : undefined} aria-current={active ? 'true' : undefined}>
                <span>{label(s)}</span>
                <b>{s.cents == null ? '—' : `${s.cents}%`}</b>
                <em className="yes">Yes {s.cents == null ? '—' : `${s.cents}¢`}</em>
                <em className="no">No {s.cents == null ? '—' : `${100 - s.cents}¢`}</em>
                {renderBook && <i className="event-ladder-caret" aria-hidden="true"><svg width="12" height="12" viewBox="0 0 12 12"><path d="M2 4l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="1.4" /></svg></i>}
              </button>
              {open && <StrikeBook market={s.market} active={active} liveBook={liveBook} getPublic={getPublic} renderBook={renderBook} onTrade={() => onSelect?.(ticker)} />}
            </div>
          )
        })}
      </div>
    </section>
  )
}
