import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { appendLog, buildPayload, controlFor, frameLabel, initialValues, redact, sendMessages, receiveMessages, splitUrl, typeTag, validate } from './specModel.js'

const spec = JSON.parse(readFileSync(new URL('./spec.generated.json', import.meta.url), 'utf8'))
const byKey = (key) => spec.messages.find((m) => m.key === key)

test('generated spec has the real servers and messages', () => {
  assert.deepEqual(spec.servers.map((s) => s.url), ['wss://api.sarvaex.com/ws', 'ws://localhost:18082/ws'])
  assert.deepEqual(sendMessages(spec).map((m) => m.key), ['auth', 'subscribe_market', 'subscribe_private', 'ping', 'subscribe_orders', 'subscribe_ticker', 'subscribe_candles', 'subscribe_lifecycle', 'subscribe_exchange', 'subscribe_notifications', 'cancel_on_disconnect'])
  assert.ok(receiveMessages(spec).map((m) => m.key).includes('market_book_snapshot'))
  assert.equal(byKey('subscribe_private').private, true)
  assert.equal(byKey('subscribe_notifications').private, true, 'notifications need authentication')
  assert.ok(receiveMessages(spec).map((m) => m.key).includes('notification'))
  assert.equal(byKey('market_book_snapshot').fields.find((f) => f.name === 'bids').items.properties.price_ticks.type, 'integer')
})

test('controls follow the schema', () => {
  const market = byKey('subscribe_market')
  assert.equal(controlFor(market.fields.find((f) => f.name === 'op')), 'select')
  assert.equal(controlFor(market.fields.find((f) => f.name === 'channel')), 'fixed')
  assert.equal(controlFor(market.fields.find((f) => f.name === 'ticker')), 'text')
  assert.equal(typeTag(market.fields.find((f) => f.name === 'op')), 'enum<string>')
  assert.equal(controlFor({ type: 'integer' }), 'number')
  assert.equal(controlFor({ type: 'boolean' }), 'toggle')
  assert.equal(controlFor({ type: 'object' }), 'json')
})

test('single-option enums are pre-selected and required fields validated', () => {
  const market = byKey('subscribe_market')
  const values = initialValues(market)
  assert.equal(values.channel, 'market')
  assert.equal(values.op, '')
  assert.deepEqual(Object.keys(validate(market, values)).sort(), ['op', 'ticker'])
  const ok = { ...values, op: 'subscribe', ticker: 'SX-FEDDEC-26OCT-H25' }
  assert.deepEqual(validate(market, ok), {})
  assert.deepEqual(buildPayload(market, ok), { op: 'subscribe', channel: 'market', ticker: 'SX-FEDDEC-26OCT-H25' })
})

test('auth needs exactly one credential and is redacted', () => {
  const auth = byKey('auth')
  const values = initialValues(auth)
  assert.equal(values.op, 'auth')
  assert.ok(validate(auth, values).token)
  assert.deepEqual(validate(auth, { ...values, token: 'eyJ' }), {})
  assert.ok(validate(auth, { ...values, token: 'eyJ', api_key: 'svx_live_x' }).api_key)
  const payload = buildPayload(auth, { ...values, token: 'eyJ' })
  assert.deepEqual(payload, { op: 'auth', token: 'eyJ' })
  assert.deepEqual(redact(payload), { op: 'auth', token: '•••••' })
})

test('payload casting drops empties and parses json/number/boolean', () => {
  const message = { key: 'x', fields: [
    { name: 'n', type: 'integer' }, { name: 'b', type: 'boolean' }, { name: 'o', type: 'object' }, { name: 's', type: 'string' },
  ] }
  assert.deepEqual(buildPayload(message, { n: '5', b: 'true', o: '{"a":1}', s: '' }), { n: 5, b: true, o: { a: 1 } })
  assert.ok(validate(message, { n: 'abc' }).n)
  assert.ok(validate(message, { o: '{bad' }).o)
})

test('new channels: optional ticker, interval enum, private flag', () => {
  const orders = byKey('subscribe_orders')
  assert.equal(orders.private, true)
  const values = { ...initialValues(orders), op: 'subscribe' }
  assert.deepEqual(validate(orders, values), {}, 'ticker is optional on orders')
  assert.deepEqual(buildPayload(orders, values), { op: 'subscribe', channel: 'orders' })
  const candles = byKey('subscribe_candles')
  assert.equal(controlFor(candles.fields.find((f) => f.name === 'interval')), 'select')
  assert.ok(validate(candles, { ...initialValues(candles), op: 'subscribe' }).ticker, 'candles need a ticker')
  assert.deepEqual(buildPayload(candles, { ...initialValues(candles), op: 'subscribe', ticker: 'SX-A', interval: '5m' }), { op: 'subscribe', channel: 'candles', ticker: 'SX-A', interval: '5m' })
  for (const key of ['order_update', 'ticker', 'candle', 'market_lifecycle', 'exchange_status', 'cancel_on_disconnect_ack']) assert.equal(byKey(key).direction, 'receive')
  const exchange = byKey('subscribe_exchange')
  assert.deepEqual(buildPayload(exchange, { ...initialValues(exchange), op: 'subscribe' }), { op: 'subscribe', channel: 'exchange' })
  const cod = byKey('cancel_on_disconnect')
  assert.equal(cod.private, true)
  assert.equal(controlFor(cod.fields.find((f) => f.name === 'enabled')), 'toggle')
  assert.deepEqual(buildPayload(cod, { ...initialValues(cod), enabled: 'true' }), { op: 'cancel_on_disconnect', enabled: true })
})

test('url split, labels and log cap', () => {
  assert.deepEqual(splitUrl('wss://api.sarvaex.com/ws'), { origin: 'wss://api.sarvaex.com', path: '/ws' })
  assert.equal(frameLabel({ type: 'market_trade', ticker: 'SX-T' }), 'market_trade · SX-T')
  assert.equal(frameLabel({ op: 'ping' }), 'ping')
  let log = []
  for (let i = 0; i < 505; i += 1) log = appendLog(log, { id: String(i) }, 500)
  assert.equal(log.length, 500)
  assert.equal(log[0].id, '5')
})
