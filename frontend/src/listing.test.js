import test from 'node:test'
import assert from 'node:assert/strict'
import {
  periodCode, periodWords, freeEventTicker, suggestSeriesCode, strikeLadder, decimalsNeeded, sortStrikes,
  strikeProblem, strikeFromTicker, questionTemplate, templateFromQuestion, strikeStep, rollForward, tickerOk,
} from './listing.js'

test('period codes use the UTC date', () => {
  assert.equal(periodCode('2026-12-15T23:59:00.000Z'), '26DEC')
  assert.equal(periodCode('2026-12-15T23:59:00.000Z', 'daily'), '26DEC15')
  assert.equal(periodCode('2026-12-31T23:59:00Z'), '26DEC')
  assert.equal(periodCode(''), '')
  assert.equal(periodWords('2026-12-15T10:00:00Z'), 'December 2026')
  assert.equal(periodWords('2026-12-05T10:00:00Z', 'daily'), '5 Dec 2026')
})

test('a taken event ticker gets -2, -3', () => {
  assert.deepEqual(freeEventTicker('USCPIYOY-26DEC', []), { ticker: 'USCPIYOY-26DEC', taken: false })
  assert.deepEqual(freeEventTicker('USCPIYOY-26DEC', ['USCPIYOY-26DEC']), { ticker: 'USCPIYOY-26DEC-2', taken: true })
  assert.equal(freeEventTicker('A-1', ['A-1', 'A-1-2']).ticker, 'A-1-2'.replace('-2', '-3'))
})

test('series code suggestion', () => {
  assert.equal(suggestSeriesCode('US CPI YoY'), 'USCPIYOY')
  assert.equal(suggestSeriesCode('The Bitcoin price'), 'BITCOINPRICE')
  assert.ok(suggestSeriesCode('A very long contract type title here').length <= 12)
  assert.ok(tickerOk(suggestSeriesCode('US CPI YoY')))
})

test('ladder maths is exact', () => {
  assert.deepEqual(strikeLadder('1.0', '2.0', '0.3').values, ['1.0', '1.3', '1.6', '1.9'])
  assert.deepEqual(strikeLadder('0.1', '0.4', '0.1').values, ['0.1', '0.2', '0.3', '0.4'])
  assert.deepEqual(strikeLadder('3', '5', '1').values, ['3', '4', '5'])
  assert.ok(strikeLadder('1', '0', '1').error)
  assert.ok(strikeLadder('1', '2', '0').error)
  assert.ok(strikeLadder('0', '1000', '1').error) // 1001 > 200
})

test('decimals come from the most precise strike', () => {
  assert.equal(decimalsNeeded(['3', '3.25', '3.5']), 2)
  assert.equal(decimalsNeeded(['3', '4']), 0)
  assert.equal(decimalsNeeded(['x', '']), null)
})

test('strikes sort numerically, not as text', () => {
  assert.deepEqual(sortStrikes(['10', '9', '2.5']), ['2.5', '9', '10'])
})

test('row checks', () => {
  const ctx = { decimals: 1, taken: ['1.5', '1.5', '2'], listed: ['3'] }
  assert.equal(strikeProblem('', ctx), 'Enter a value.')
  assert.equal(strikeProblem('abc', ctx), 'Not a number.')
  assert.equal(strikeProblem('1.55', ctx), 'More than 1 decimal.')
  assert.equal(strikeProblem('1.5', ctx), 'Duplicate.')
  assert.equal(strikeProblem('3', ctx), 'Already listed, will be skipped.')
  assert.equal(strikeProblem('2', ctx), '')
})

test('strike from ticker and question template round trip', () => {
  assert.equal(strikeFromTicker('SX-USCPIYOY-26DEC-T1.5'), '1.5')
  assert.equal(strikeFromTicker('SXF-USCPIYOY-26DEC'), '')
  const t = questionTemplate('US CPI YoY', 'December 2026', 'above', false, '%')
  assert.equal(t, 'Will US CPI YoY for December 2026 be above {strike}%?')
  assert.equal(templateFromQuestion('Will US CPI YoY for December 2026 be above 1.5%?', '1.5'), 'Will US CPI YoY for December 2026 be above {strike}%?')
  assert.equal(templateFromQuestion('strike 1.5 and 1.5 again', '1.5'), '') // twice: refuse
})

test('step and roll forward', () => {
  assert.equal(strikeStep(['1.0', '1.5', '2.0', '3.0']), '0.5')
  assert.equal(strikeStep(['1']), '')
  assert.equal(rollForward('2026-12-15T10:00:00.000Z'), '2027-01-15T10:00:00.000Z')
  assert.equal(rollForward('2026-01-31T10:00:00.000Z'), '2026-02-28T10:00:00.000Z')
  assert.equal(rollForward('2026-12-15T10:00:00.000Z', 'daily'), '2026-12-16T10:00:00.000Z')
})

import { buildBody, deriveListing, fromLastEvent, toUtcIso } from './listing.js'

const BLANK = {
  type: 'pair', eventMode: 'new', eventTicker: '', eventEdit: false, eventTitle: '', titleEdited: false, period: 'monthly',
  seriesMode: 'existing', seriesTicker: '', seriesTitle: '', existingEvent: '', existingSeries: 'USCPIYOY',
  decimalsOverride: '', question: '', questionEdited: false, unit: '%', comparator: 'above', inclusive: false,
  strikes: [{ id: 1, k: '3' }, { id: 2, k: '2.5' }], closeAt: '2026-12-15T10:00', tz: 'utc', resolveAt: '', source: 'BLS',
  category: 'Economics', subcategory: '', region: 'US', priority: 'P2', shortTitle: '', whyNow: '',
  underlying: 'US CPI YoY (%)', bandMin: '0.01', bandMax: '10', unitDivider: '100', usdPerUnit: '100', maxOrder: '100000', posLimit: '250000', state: 'OPEN',
}
const OPTS = { series: [{ series_ticker: 'USCPIYOY', title: 'US CPI YoY' }], events: [{ event_ticker: 'USCPIYOY-26NOV', series_ticker: 'USCPIYOY', title: 'US CPI YoY — November 2026', outcome_divider: 10, contracts: [{ ticker: 'SX-USCPIYOY-26NOV-T3', kind: 'BINARY' }] }] }

test('a new monthly event is built from series and close date only', () => {
  const d = deriveListing(BLANK, OPTS)
  assert.equal(d.eventKey, 'USCPIYOY-26DEC')
  assert.equal(d.eventTitle, 'US CPI YoY — December 2026')
  assert.equal(d.decimals, 1)
  assert.equal(d.question, 'Will US CPI YoY for December 2026 be above {strike}%?')
  const { body, problems } = buildBody(BLANK, d)
  assert.deepEqual(problems, [])
  assert.deepEqual(body.contracts.map((c) => c.ticker), ['SX-USCPIYOY-26DEC-T2.5', 'SX-USCPIYOY-26DEC-T3', 'SXF-USCPIYOY-26DEC'])
  assert.equal(body.event.event_ticker, 'USCPIYOY-26DEC')
  assert.equal(body.event.outcome_divider, 10)
  assert.equal(body.contracts[0].question, 'Will US CPI YoY for December 2026 be above 2.5%?')
  assert.equal(body.contracts[0].meta.question_template, d.question)
  assert.equal(body.contracts[0].meta.pair_id, 'USCPIYOY-26DEC')
  assert.equal(toUtcIso('2026-12-15T10:00', 'utc'), '2026-12-15T10:00:00.000Z')
})

test('a taken event ticker is suffixed and an existing event locks decimals and flags listed strikes', () => {
  const taken = { ...BLANK, closeAt: '2026-11-20T10:00' }
  assert.equal(deriveListing(taken, OPTS).eventKey, 'USCPIYOY-26NOV-2')
  const add = { ...BLANK, eventMode: 'existing', existingEvent: 'USCPIYOY-26NOV', strikes: [{ id: 1, k: '3' }, { id: 2, k: '3.5' }] }
  const d = deriveListing(add, OPTS)
  assert.equal(d.eventKey, 'USCPIYOY-26NOV')
  assert.equal(d.decimals, 1)
  assert.equal(d.rowProblems[0], 'Already listed, will be skipped.')
  assert.equal(d.rowProblems[1], '')
  const { body, problems } = buildBody(add, d)
  assert.ok(!problems.includes('Fix the strikes marked in red.'))
  assert.equal(body.event, undefined)
})

test('bad rows block the form', () => {
  const bad = { ...BLANK, decimalsOverride: '0', strikes: [{ id: 1, k: '3.5' }] }
  const { problems } = buildBody(bad, deriveListing(bad, OPTS))
  assert.ok(problems.includes('Fix the strikes marked in red.'))
})

test('copy from last event pre-fills the form and rolls the date', () => {
  const last = {
    event: { event_ticker: 'USCPIYOY-26NOV', outcome_divider: 10 },
    binary: { comparator: 'above', inclusive: false, strike: '3', question: 'Will US CPI YoY for November 2026 be above 3%?', close_at: '2026-11-20T10:00:00Z', settlement_source: 'BLS', max_order_size: 5000, position_limit_per_user: 9000, meta: { category: 'Economics', region: 'US', question_template: 'Will US CPI YoY for November 2026 be above {strike}%?' } },
    scalar: { underlying: 'US CPI YoY (%)', divider: 100, multiplier_micro_per_display_unit: 100000000, min_price_ticks: 1, max_price_ticks: 1000, close_at: '2026-11-20T10:00:00Z', settlement_source: 'BLS', meta: {} },
    strikes: ['2.5', '3', '3.5'],
  }
  const p = fromLastEvent(last, 'monthly')
  assert.equal(p.type, 'pair')
  assert.equal(p.closeAt, '2026-12-20T10:00')
  assert.equal(p.genStep, '0.5')
  assert.equal(p.bandMin, '2')
  assert.equal(p.bandMax, '4')
  assert.equal(p.usdPerUnit, '100')
  assert.equal(p.maxOrder, '5000')
  assert.equal(p.decimalsOverride, '1')
  assert.deepEqual(p.strikes.map((r) => r.k), ['2.5', '3', '3.5'])
  assert.equal(fromLastEvent({}), null)
})

test('negative strikes work for rate markets', () => {
  assert.deepEqual(strikeLadder('-1.0', '0.5', '0.5').values, ['-1.0', '-0.5', '0.0', '0.5'])
  assert.deepEqual(sortStrikes(['0.5', '-0.25', '-1']), ['-1', '-0.25', '0.5'])
  assert.equal(strikeFromTicker('SX-FEDUB-26DEC-T-0.5'), '-0.5')
  assert.equal(strikeProblem('-0.5', { decimals: 1, taken: ['-0.5'], listed: [] }), '')
  assert.equal(decimalsNeeded(['-0.25', '1']), 2)
  const neg = { ...BLANK, strikes: [{ id: 1, k: '-0.5' }, { id: 2, k: '0.5' }], type: 'binary' }
  const { body, problems } = buildBody(neg, deriveListing(neg, OPTS))
  assert.deepEqual(problems, [])
  assert.deepEqual(body.contracts.map((c) => c.ticker), ['SX-USCPIYOY-26DEC-T-0.5', 'SX-USCPIYOY-26DEC-T0.5'])
  assert.equal(body.contracts[0].payoff.strike, '-0.5')
})
