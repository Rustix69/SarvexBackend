// A binary market has one order book, kept in YES prices. Like Kalshi, it can
// be read from either side: a YES bid at p is a NO ask at 100 − p, and a YES
// ask at p is a NO bid at 100 − p. Both views are always best first.
export const BINARY_PAYOUT_TICKS = 100

const priceOf = (level) => Number(level?.price_ticks ?? level?.priceTicks ?? 0)

function mirror(level) {
  return {
    price_ticks: BINARY_PAYOUT_TICKS - priceOf(level),
    total_qty: level.total_qty ?? level.totalQty,
    order_count: level.order_count ?? level.orderCount,
  }
}

/** The book in one outcome's terms: `{ bids, asks }`, best first. */
export function outcomeBook(book, outcome = 'YES') {
  const bids = book?.bids || []
  const asks = book?.asks || []
  if (outcome !== 'NO') return { ...book, bids, asks }
  return { ...book, bids: asks.map(mirror), asks: bids.map(mirror) }
}

/** Best bid and ask for both outcomes (null where a side is empty). */
export function bestOutcomePrices(book) {
  const yesBid = book?.bids?.length ? priceOf(book.bids[0]) : null
  const yesAsk = book?.asks?.length ? priceOf(book.asks[0]) : null
  return {
    yesBid,
    yesAsk,
    noBid: yesAsk == null ? null : BINARY_PAYOUT_TICKS - yesAsk,
    noAsk: yesBid == null ? null : BINARY_PAYOUT_TICKS - yesBid,
  }
}

/**
 * The order to send for a ticket, Kalshi style: the outcome is the side and
 * the price is in that outcome's terms ("buy NO at 40¢" pays 40¢).
 */
export function ticketOrder({ outcome, tab, orderType, limitPrice }) {
  return {
    side: outcome === 'NO' ? 'NO' : 'YES',
    action: tab === 'sell' ? 'SELL' : 'BUY',
    order_type: orderType === 'market' ? 'MARKET' : 'LIMIT',
    price_ticks: orderType === 'market' ? 0 : limitPrice,
    tif: orderType === 'market' ? 'IOC' : 'GTC',
  }
}

const qtyOf = (level) => (level ? Number(level.total_qty ?? level.totalQty ?? 0) : null)

/**
 * Best bid and ask, with the size resting there, for YES and for NO. Each is
 * null when that side of the book is empty.
 */
export function outcomeQuotes(book) {
  const quote = (outcome) => {
    const { bids, asks } = outcomeBook(book, outcome)
    return {
      bid: bids.length ? priceOf(bids[0]) : null,
      bidQty: qtyOf(bids[0]),
      ask: asks.length ? priceOf(asks[0]) : null,
      askQty: qtyOf(asks[0]),
    }
  }
  return { YES: quote('YES'), NO: quote('NO') }
}

/**
 * Both outcome ladders for a side-by-side book, trimmed to `depth` levels a
 * side. The ask and bid stacks are padded with nulls to the same height in both
 * ladders, so the two spread lines sit level. Asks are worst first (top down),
 * bids best first.
 */
export function dualLadders(book, depth = 8) {
  const yes = outcomeBook(book, 'YES')
  const no = outcomeBook(book, 'NO')
  const above = Math.max(Math.min(yes.asks.length, depth), Math.min(no.asks.length, depth))
  const below = Math.max(Math.min(yes.bids.length, depth), Math.min(no.bids.length, depth))
  const ladder = (view) => {
    const asks = view.asks.slice(0, depth).reverse()
    const bids = view.bids.slice(0, depth)
    return {
      asks: [...Array(above - asks.length).fill(null), ...asks],
      bids: [...bids, ...Array(below - bids.length).fill(null)],
    }
  }
  return { YES: ladder(yes), NO: ladder(no) }
}

/**
 * What the ticket should show after a click on a price: an ask is bought at
 * that price, a bid is sold into. Prices are in the outcome's own terms.
 */
export function ticketPreset(outcome, type, price, orderType = 'limit') {
  return { outcome: outcome === 'NO' ? 'NO' : 'YES', tab: type === 'bid' ? 'sell' : 'buy', orderType, limitPrice: price }
}
