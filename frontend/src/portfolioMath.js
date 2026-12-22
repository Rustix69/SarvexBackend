// Pure helpers for the Portfolio tab's Positions and Orders tables.
// Amounts are micro-USDC; binary prices are cents (1-99). A position's net
// quantity is in YES terms: positive = long Yes, negative = long No.

const MICRO_PER_CENT = 10000
const MICRO_PER_DOLLAR = 1000000

// What a Yes/No position looks like from its own side: a No holder paid
// (100 - YES average) per contract and sees the No price (100 - YES mark).
export function binarySideValues({ qty, avgMicro, markTicks }) {
  const size = Math.abs(Number(qty) || 0)
  const noSide = Number(qty) < 0
  const yesAvg = Number(avgMicro) || 0
  const mark = Number(markTicks) || 0
  const paidEachMicro = noSide ? Math.max(0, MICRO_PER_DOLLAR - yesAvg) : yesAvg
  const priceNowTicks = mark ? (noSide ? 100 - mark : mark) : 0
  const priceNowMicro = priceNowTicks * MICRO_PER_CENT
  const paidMicro = size * paidEachMicro
  const valueMicro = priceNowMicro ? size * priceNowMicro : 0
  return {
    side: noSide ? 'No' : 'Yes',
    size,
    paidEachMicro,
    priceNowTicks,
    paidMicro,
    valueMicro,
    changeMicro: priceNowMicro && paidEachMicro ? valueMicro - paidMicro : 0,
    ifRightMicro: size * MICRO_PER_DOLLAR,
    ifWrongMicro: paidMicro,
  }
}

export function daysUntil(seconds, nowMs) {
  const s = Number(seconds)
  if (!s) return null
  return Math.ceil((s * 1000 - nowMs) / 86400000)
}

export const POSITION_SORTS = {
  soonest: 'Closing soonest',
  latest: 'Closing latest',
  value: 'Largest value',
  gain: 'Biggest gain',
  loss: 'Biggest loss',
}

// Rows: { open, closeSeconds, valueMicro, changeMicro, kind: 'binary'|'future', days }
export function filterPositionRows(rows, { kind = 'all', closing = 'all' } = {}) {
  return rows.filter((row) => {
    if (kind === 'binary' && row.kind !== 'binary') return false
    if (kind === 'future' && row.kind !== 'future') return false
    if (closing === 'all') return true
    if (!row.open || row.days == null) return false
    return row.days <= (closing === '7' ? 7 : 30)
  })
}

export function sortPositionRows(rows, sort = 'soonest') {
  const far = Number.MAX_SAFE_INTEGER
  const by = {
    soonest: (a, b) => (a.closeSeconds || far) - (b.closeSeconds || far),
    latest: (a, b) => (b.closeSeconds || 0) - (a.closeSeconds || 0),
    value: (a, b) => b.valueMicro - a.valueMicro,
    gain: (a, b) => b.changeMicro - a.changeMicro,
    loss: (a, b) => a.changeMicro - b.changeMicro,
  }[sort] || (() => 0)
  // Open positions first, closed ones after, each group in the chosen order.
  return [...rows].sort((a, b) => Number(b.open) - Number(a.open) || by(a, b))
}

export function ordersFilter(orders, kind, isFuture) {
  if (kind === 'binary') return orders.filter((order) => !isFuture(order))
  if (kind === 'future') return orders.filter((order) => isFuture(order))
  return orders
}
