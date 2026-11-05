import test from 'node:test'
import assert from 'node:assert/strict'
import { bestOutcomePrices, dualLadders, outcomeBook, outcomeQuotes, ticketOrder, ticketPreset } from './outcomeBook.js'

const book = {
  bids: [{ price_ticks: 42, total_qty: 5, order_count: 1 }, { price_ticks: 40, total_qty: 2, order_count: 1 }],
  asks: [{ price_ticks: 44, total_qty: 7, order_count: 2 }, { price_ticks: 47, total_qty: 1, order_count: 1 }],
}

test('the NO view mirrors the one YES book, best first', () => {
  const no = outcomeBook(book, 'NO')
  assert.deepEqual(no.bids.map((l) => [l.price_ticks, l.total_qty]), [[56, 7], [53, 1]])
  assert.deepEqual(no.asks.map((l) => [l.price_ticks, l.total_qty]), [[58, 5], [60, 2]])
  assert.deepEqual(outcomeBook(book, 'YES').bids, book.bids)
})

test('best prices for both outcomes add up to 100', () => {
  assert.deepEqual(bestOutcomePrices(book), { yesBid: 42, yesAsk: 44, noBid: 56, noAsk: 58 })
  assert.deepEqual(bestOutcomePrices({ bids: [], asks: [] }), { yesBid: null, yesAsk: null, noBid: null, noAsk: null })
})

test('a NO ticket sends side NO with the NO price', () => {
  assert.deepEqual(ticketOrder({ outcome: 'NO', tab: 'buy', orderType: 'limit', limitPrice: 40 }),
    { side: 'NO', action: 'BUY', order_type: 'LIMIT', price_ticks: 40, tif: 'GTC' })
  assert.deepEqual(ticketOrder({ outcome: 'YES', tab: 'sell', orderType: 'market', limitPrice: 55 }),
    { side: 'YES', action: 'SELL', order_type: 'MARKET', price_ticks: 0, tif: 'IOC' })
})

test('quotes for both outcomes: a NO bid is 100 minus the YES ask', () => {
  assert.deepEqual(outcomeQuotes(book), {
    YES: { bid: 42, bidQty: 5, ask: 44, askQty: 7 },
    NO: { bid: 56, bidQty: 7, ask: 58, askQty: 5 },
  })
  assert.deepEqual(outcomeQuotes({ bids: [], asks: [] }).NO, { bid: null, bidQty: null, ask: null, askQty: null })
})

test('side-by-side ladders line their spreads up', () => {
  const lopsided = { bids: [{ price_ticks: 42, total_qty: 5 }], asks: [{ price_ticks: 44, total_qty: 7 }, { price_ticks: 47, total_qty: 1 }, { price_ticks: 50, total_qty: 3 }] }
  const { YES, NO } = dualLadders(lopsided)
  // YES: 3 asks over 1 bid; NO: 1 ask over 3 bids. Both pad to 3 over 3.
  assert.equal(YES.asks.length, 3)
  assert.equal(NO.asks.length, 3)
  assert.equal(YES.bids.length, 3)
  assert.equal(NO.bids.length, 3)
  assert.deepEqual(YES.asks.map((l) => l?.price_ticks ?? null), [50, 47, 44])
  assert.deepEqual(NO.asks.map((l) => l?.price_ticks ?? null), [null, null, 58])
  assert.deepEqual(NO.bids.map((l) => l?.price_ticks ?? null), [56, 53, 50])
  assert.deepEqual(YES.bids.map((l) => l?.price_ticks ?? null), [42, null, null])
  assert.equal(dualLadders(lopsided, 2).YES.asks.length, 2)
})

test('clicking an ask buys it, clicking a bid sells into it', () => {
  assert.deepEqual(ticketPreset('NO', 'ask', 58), { outcome: 'NO', tab: 'buy', orderType: 'limit', limitPrice: 58 })
  assert.deepEqual(ticketPreset('YES', 'bid', 42), { outcome: 'YES', tab: 'sell', orderType: 'limit', limitPrice: 42 })
})
