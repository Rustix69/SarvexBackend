import test from 'node:test'
import assert from 'node:assert/strict'
import { binarySideValues, daysUntil, filterPositionRows, sortPositionRows } from './portfolioMath.js'

test('a Yes position is valued at the Yes price', () => {
  const v = binarySideValues({ qty: 200, avgMicro: 280000, markTicks: 31 })
  assert.equal(v.side, 'Yes')
  assert.equal(v.paidMicro, 56000000)
  assert.equal(v.valueMicro, 62000000)
  assert.equal(v.changeMicro, 6000000)
  assert.equal(v.ifRightMicro, 200000000)
  assert.equal(v.ifWrongMicro, 56000000)
})

test('a No position is seen from the No side', () => {
  // Short 150 YES at 40: paid 60 each for No; Yes now 38 -> No now 62.
  const v = binarySideValues({ qty: -150, avgMicro: 400000, markTicks: 38 })
  assert.equal(v.side, 'No')
  assert.equal(v.paidEachMicro, 600000)
  assert.equal(v.priceNowTicks, 62)
  assert.equal(v.valueMicro, 93000000)
  assert.equal(v.changeMicro, 3000000)
  assert.equal(v.ifRightMicro, 150000000)
})

test('no mark means no value or change, not a fake loss', () => {
  const v = binarySideValues({ qty: 10, avgMicro: 500000, markTicks: 0 })
  assert.equal(v.valueMicro, 0)
  assert.equal(v.changeMicro, 0)
})

test('daysUntil rounds up and tolerates a missing date', () => {
  const now = Date.UTC(2026, 11, 23)
  assert.equal(daysUntil(now / 1000 + 86400 * 12 - 60, now), 12)
  assert.equal(daysUntil(0, now), null)
})

const rows = [
  { id: 'a', open: true, kind: 'binary', closeSeconds: 300, days: 12, valueMicro: 5, changeMicro: -2 },
  { id: 'b', open: true, kind: 'future', closeSeconds: 100, days: 40, valueMicro: 9, changeMicro: 4 },
  { id: 'c', open: false, kind: 'binary', closeSeconds: 50, days: null, valueMicro: 0, changeMicro: 0 },
]

test('filters by kind and closing window; closed rows only show under "all"', () => {
  assert.deepEqual(filterPositionRows(rows, { kind: 'future' }).map((r) => r.id), ['b'])
  assert.deepEqual(filterPositionRows(rows, { closing: '30' }).map((r) => r.id), ['a'])
  assert.deepEqual(filterPositionRows(rows, {}).map((r) => r.id), ['a', 'b', 'c'])
})

test('sorts open positions first, then by the chosen order', () => {
  assert.deepEqual(sortPositionRows(rows, 'soonest').map((r) => r.id), ['b', 'a', 'c'])
  assert.deepEqual(sortPositionRows(rows, 'value').map((r) => r.id), ['b', 'a', 'c'])
  assert.deepEqual(sortPositionRows(rows, 'loss').map((r) => r.id), ['a', 'b', 'c'])
})
