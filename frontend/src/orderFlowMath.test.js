import test from 'node:test'
import assert from 'node:assert/strict'
import { FLOW_RANGES, flowPath, flowSeries, fmtUsd, flowScales, timeTickValues, flowTime, marketStats } from './orderFlowMath.js'

test('range buttons map to the intervals the gateway accepts', () => {
  assert.deepEqual(Object.values(FLOW_RANGES).map((r) => r.interval), ['5m', '15m', '1h', '4h', '1d', '1d'])
  assert.equal(flowPath('SX-A-T1', '1D', 1_000_000_000_000), '/v1/markets/SX-A-T1/flow?interval=1h&limit=500&from=999913600')
  assert.equal(flowPath('SX-A-T1', 'ALL'), '/v1/markets/SX-A-T1/flow?interval=1d&limit=500')
})

test('buckets become dollars, sorted, with a running net', () => {
  const s = flowSeries({ buckets: [
    { ts: 2000, yes_micro_usdc: 5_000_000, no_micro_usdc: 1_000_000, fills: 2 },
    { ts: 1000, yes_micro_usdc: 1_000_000, no_micro_usdc: 3_000_000, fills: 1 },
  ] })
  assert.deepEqual(s.map((p) => p.t), [1000, 2000])
  assert.deepEqual(s.map((p) => p.net), [-2, 2]) // -2, then -2 + 4
  assert.equal(s[1].yes, 5)
  assert.equal(flowSeries(null).length, 0)
})

test('the API running net wins when present', () => {
  const s = flowSeries({ buckets: [{ ts: 1, yes_micro_usdc: 1_000_000, no_micro_usdc: 0, net_cumulative_micro_usdc: 9_000_000 }] })
  assert.equal(s[0].net, 9)
})

test('compact dollars', () => {
  assert.equal(fmtUsd(12.4), '$12')
  assert.equal(fmtUsd(1250), '$1.3k')
  assert.equal(fmtUsd(-608), '-$608')
  assert.equal(fmtUsd(3_400_000), '$3.4M')
})

test('scales never collapse to zero', () => {
  assert.deepEqual(flowScales([]), { barMax: 1, netMax: 1 })
  assert.deepEqual(flowScales([{ yes: 10, no: 4, net: -30 }]), { barMax: 10, netMax: 30 })
})

test('ticks and times', () => {
  assert.deepEqual(timeTickValues(0, 100, 4), [0, 25, 50, 75, 100])
  const t = Date.UTC(2026, 11, 7, 10, 5)
  assert.equal(flowTime(t, '1D'), '10:05')
  assert.equal(flowTime(t, '1W'), '7 Dec 10:05')
  assert.equal(flowTime(t, 'ALL'), 'Dec 7, 2026')
})

test('page stats come from fills already loaded', () => {
  const fills = [{ global_seq: 2, price_ticks: 51, count: 100 }, { global_seq: 1, price_ticks: 40, count: 50 }]
  const s = marketStats(fills, 51, 54)
  assert.equal(s.last, 51)
  assert.equal(s.spread, 3)
  assert.equal(s.volume, 71)
  assert.equal(s.fills, 2)
  assert.equal(marketStats([], 0, 0).last, null)
})
