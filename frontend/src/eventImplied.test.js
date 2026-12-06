import test from 'node:test'
import assert from 'node:assert/strict'
import { priceToProb, nonIncreasing, impliedFromStrikes, strikeOf, unitOf, eventStrikes, formatImplied } from './eventImplied.js'

const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} != ${b}`)
const above = (strike, cents) => ({ strike, comparator: 'above', prob: priceToProb(cents) })

test('prices become probabilities', () => {
  assert.equal(priceToProb(46), 0.46)
  assert.equal(priceToProb(120), 1)
  assert.equal(priceToProb(null), null)
  assert.equal(priceToProb('x'), null)
})

test('the fit is non-increasing and keeps good curves as they are', () => {
  assert.deepEqual(nonIncreasing([0.9, 0.7, 0.4]), [0.9, 0.7, 0.4])
  // 93, 94, 98 (the Kalshi screenshot's first rows) pool to their average.
  const fit = nonIncreasing([0.93, 0.94, 0.98, 0.5])
  fit.slice(0, 3).forEach((v) => close(v, 0.95))
  assert.equal(fit[3], 0.5)
})

test('implied value is the probability-weighted middle of the buckets', () => {
  // S = 90%, 60%, 20% at 3, 4, 5: buckets <=3: 10% @2.5, 3-4: 30% @3.5, 4-5: 40% @4.5, >5: 20% @5.5.
  const r = impliedFromStrikes([above(3, 90), above(4, 60), above(5, 20)])
  close(r.expected, 0.1 * 2.5 + 0.3 * 3.5 + 0.4 * 4.5 + 0.2 * 5.5)
  assert.deepEqual(r.buckets.map((b) => Math.round(b.prob * 100)), [10, 30, 40, 20])
  close(r.median.value, 4.25) // 60% at 4 down to 20% at 5: 50% is a quarter of the way
  assert.equal(r.smoothed, false)
  close(r.tailMass, 0.3)
})

test('below strikes and noisy prices', () => {
  // "below 4 at 40c" means 60% above 4.
  const r = impliedFromStrikes([above(3, 90), { strike: 4, comparator: 'below', prob: 0.4 }, above(5, 20)])
  close(r.curve[1].above, 0.6)
  const noisy = impliedFromStrikes([above(1, 93), above(1.25, 94), above(1.5, 98), above(1.75, 10)])
  assert.equal(noisy.smoothed, true)
  assert.ok(noisy.buckets.every((b) => b.prob >= -1e-12))
  close(noisy.buckets.reduce((t, b) => t + b.prob, 0), 1)
})

test('medians outside the ladder are bounds', () => {
  assert.deepEqual(impliedFromStrikes([above(1, 30), above(2, 10)]).median, { value: 1, bound: 'below' })
  assert.deepEqual(impliedFromStrikes([above(1, 95), above(2, 80)]).median, { value: 2, bound: 'above' })
  assert.equal(impliedFromStrikes([above(1, 50)]), null)
  assert.equal(impliedFromStrikes([above(1, 50), { strike: 2, comparator: 'above', prob: null }]), null)
})

test('reading strike contracts from markets', () => {
  const m = { ticker: 'SX-FEDUB-27DEC-T3.25', question: 'Will the upper bound be above 3.25% at the end of 2027?', payoff_rule: { type: 'range', lo: 326, hi: null } }
  assert.deepEqual(strikeOf(m), { strike: 3.25, text: '3.25', comparator: 'above', prefix: '', suffix: '%' })
  assert.equal(strikeOf({ ticker: 'SX-X-26DEC-T5', question: 'Will it be below 5?' }).comparator, 'below')
  assert.equal(strikeOf({ ticker: 'SX-HIGHNY-26OCT15-B64.5', question: 'between' }), null)
  assert.deepEqual(unitOf('Will Nvidia EPS be above $0.85?', '0.85'), { prefix: '$', suffix: '' })
  assert.deepEqual(unitOf('Will WTI settle above $100.00/bbl?', '100'), { prefix: '$', suffix: '' })
  assert.deepEqual(unitOf('Will BTC be at or above $80,000?', '80000'), { prefix: '$', suffix: '' })
  const markets = [
    { ticker: 'SX-E-T2', event_ticker: 'E', kind: 1, question: 'above 2%?' },
    { ticker: 'SX-E-T1', event_ticker: 'E', kind: 1, question: 'above 1%?' },
    { ticker: 'SXF-E', event_ticker: 'E', kind: 2 },
    { ticker: 'SX-F-T1', event_ticker: 'F', kind: 1, question: 'above 1%?' },
  ]
  assert.deepEqual(eventStrikes(markets[0], markets).map((s) => s.market.ticker), ['SX-E-T1', 'SX-E-T2'])
  assert.equal(formatImplied(3.4166, [{ text: '3.25', prefix: '', suffix: '%' }]), '3.417%')
  assert.equal(formatImplied(80250, [{ text: '80000', prefix: '$', suffix: '' }]), '$80,250.0')
})

test('implied history moves only on trades and ends at the current marks', async () => {
  const { impliedHistory } = await import('./eventImplied.js')
  const strikes = [{ ticker: 'A', strike: 3, comparator: 'above' }, { ticker: 'B', strike: 4, comparator: 'above' }]
  const h = impliedHistory(strikes, {
    A: [{ ts: '2026-12-01T00:00:00Z', close: 80 }, { ts: '2026-12-02T00:00:00Z', close: 90 }],
    B: [{ ts: '2026-12-01T12:00:00Z', close: 40 }],
  }, { A: 90, B: 20 }, Date.parse('2026-12-03T00:00:00Z'))
  // Point 1 has one priced strike only (no value); then 80/40, 90/40, and the marks 90/20.
  assert.equal(h.length, 3)
  close(h[0].value, 0.2 * 2.5 + 0.4 * 3.5 + 0.4 * 4.5)
  close(h[1].value, 0.1 * 2.5 + 0.5 * 3.5 + 0.4 * 4.5)
  close(h[2].value, 0.1 * 2.5 + 0.7 * 3.5 + 0.2 * 4.5)
  assert.equal(h[2].t, Date.parse('2026-12-03T00:00:00Z'))
  const one = impliedHistory([strikes[0]], { A: [{ ts: '2026-12-01T00:00:00Z', close: 80 }] }, { A: 85 }, Date.parse('2026-12-03T00:00:00Z'))
  assert.deepEqual(one.map((p) => p.value), [80, 85])
})

test('axis ticks are round numbers', async () => {
  const { niceTicks } = await import('./eventImplied.js')
  assert.deepEqual(niceTicks(3.05, 3.7), [3.2, 3.4, 3.6])
  assert.deepEqual(niceTicks(0, 100), [0, 25, 50, 75, 100])
  assert.deepEqual(niceTicks(5, 5), [5])
})
