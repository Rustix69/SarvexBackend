import test from 'node:test'
import assert from 'node:assert/strict'
import { monotonePath, timeTicks, valueAt, nearestPoint, strikeSeries, pickStrikes, seriesCurve } from './probChartMath.js'

test('smooth path starts, ends and stays flat where values are equal', () => {
  assert.equal(monotonePath([]), '')
  assert.equal(monotonePath([{ x: 0, y: 5 }]), 'M0 5')
  const p = monotonePath([{ x: 0, y: 10 }, { x: 10, y: 10 }, { x: 20, y: 0 }])
  assert.ok(p.startsWith('M0 10 C'))
  assert.ok(p.endsWith(' 20 0'))
  // The flat first segment keeps both control points at y = 10 (no overshoot).
  assert.match(p, /^M0 10 C3\.33 10 6\.67 10 10 10/)
})

test('time ticks are calendar aligned', () => {
  const t0 = new Date(2026, 0, 15).getTime(), t1 = new Date(2026, 11, 20).getTime()
  const ticks = timeTicks(t0, t1)
  assert.ok(ticks.length >= 3 && ticks.length <= 7, String(ticks.length))
  assert.ok(ticks.every((k) => new Date(k.t).getDate() === 1))
  const years = timeTicks(new Date(2022, 0, 1).getTime(), new Date(2037, 0, 1).getTime())
  assert.ok(years.length >= 3 && years.length <= 8)
  assert.ok(years.every((k) => /^\d{4}$/.test(k.label)))
  assert.deepEqual(timeTicks(5, 5), [])
})

test('values at a time', () => {
  const pts = [{ t: 10, v: 1 }, { t: 20, v: 2 }]
  assert.equal(valueAt(pts, 5), null)
  assert.equal(valueAt(pts, 15), 1)
  assert.equal(valueAt(pts, 25), 2)
  assert.equal(nearestPoint(pts, 16).v, 2)
})

test('strike lines end at the current mark; the strikes nearest 50% are drawn', () => {
  const s = strikeSeries(['A', 'B'], { A: [{ ts: '2026-12-02T00:00:00Z', close: 60 }, { ts: '2026-12-01T00:00:00Z', close: 55 }] }, { A: 62, B: 30 }, Date.parse('2026-12-03T00:00:00Z'))
  assert.deepEqual(s.A.map((p) => p.v), [55, 60, 62])
  assert.deepEqual(s.B.map((p) => p.v), [30])
  const picked = pickStrikes([{ strike: 1, cents: 95 }, { strike: 2, cents: 70 }, { strike: 3, cents: 45 }, { strike: 4, cents: 10 }, { strike: 5, cents: null }], 2)
  assert.deepEqual(picked.map((p) => p.strike), [2, 3])
})

test('series curve: realized results and market-implied values per event', () => {
  const events = [
    { event_ticker: 'E1', expected_resolution_at: '2026-09-30T00:00:00Z', outcome_grid: { divider: 100 } },
    { event_ticker: 'E2', expected_resolution_at: '2026-12-31T00:00:00Z', outcome_grid: { divider: 100 } },
    { event_ticker: 'E3', expected_resolution_at: '2027-12-31T00:00:00Z', outcome_grid: { divider: 100 } },
    { event_ticker: 'E4', expected_resolution_at: '2028-12-31T00:00:00Z', outcome_grid: { divider: 100 } },
  ]
  const c = seriesCurve(events, { E1: { numeric_value: 425, status: 'RESOLUTION_STATUS_FINAL' }, E2: { numeric_value: 400, status: 'RESOLUTION_STATUS_PROPOSED' } }, {
    E2: [{ strike: 3, comparator: 'above', cents: 90 }, { strike: 4, comparator: 'above', cents: 40 }],
    E3: [{ strike: 3, comparator: 'above', cents: 50 }, { strike: 3.5, comparator: 'above', cents: 20 }],
  })
  assert.deepEqual(c.realized.map((p) => p.v), [4.25])
  assert.deepEqual(c.implied.map((p) => p.event.event_ticker), ['E2', 'E3']) // E2 not final yet; E4 has no strikes
  assert.ok(c.implied[1].v > 2.5 && c.implied[1].v < 3.5)
})
