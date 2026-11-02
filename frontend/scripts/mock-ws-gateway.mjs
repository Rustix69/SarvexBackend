#!/usr/bin/env node
// Minimal stand-in for gw-ws (protocol sarvaex-ws/1) so the WebSocket Playground can be
// developed without Postgres/NATS/the matching engine.
//
//   npm run mock:ws            # ws://localhost:18082/ws  (matches the "Local" server in the spec)
//   MOCK_WS_PORT=19000 npm run mock:ws
//
// Credentials accepted by `auth`: api_key "svx_live_mock" or any token starting with "mock.".
import { WebSocketServer } from 'ws'

const port = Number(process.env.MOCK_WS_PORT || 18082)
const wss = new WebSocketServer({ port, path: '/ws' })
const MAX_SUBSCRIPTIONS = 50

const books = {
  'SX-FEDDEC-26OCT-H25': { bids: [[49, 120], [48, 80]], asks: [[51, 96], [52, 60]] },
  'SXF-USCPIYOY-26SEP': { bids: [[429, 5]], asks: [[431, 7]] },
}
let seq = 8200
const level = ([price_ticks, total_qty]) => ({ price_ticks, total_qty, order_count: 1 })
const send = (socket, frame) => socket.readyState === socket.OPEN && socket.send(JSON.stringify(frame))
const error = (socket, code, message) => send(socket, { type: 'error', code, message })

wss.on('connection', (socket) => {
  let user = null
  const subscriptions = new Set()
  const timers = new Set()
  send(socket, { type: 'connected', service: 'gw-ws', protocol: 'sarvaex-ws/1', authenticated: false })

  socket.on('message', (data) => {
    let command
    try {
      command = JSON.parse(String(data))
    } catch {
      return error(socket, 'INVALID_MESSAGE', 'body must be a JSON object with an `op` field')
    }
    const op = String(command.op || '').toLowerCase()
    if (op === 'ping') return send(socket, { type: 'pong', ts: new Date().toISOString() })
    if (op === 'auth') {
      const ok = command.api_key === 'svx_live_mock' || String(command.token || '').startsWith('mock.')
      if (!ok) return error(socket, 'UNAUTHENTICATED', 'invalid or expired token / api_key, or missing websocket:read scope')
      user = command.api_key ? 'alice_1' : String(command.token).slice(5) || 'alice_1'
      return send(socket, { type: 'authenticated', user_id: user })
    }
    if (op !== 'subscribe' && op !== 'unsubscribe') return error(socket, 'UNSUPPORTED_OPERATION', 'op must be one of subscribe, unsubscribe, auth, ping')
    const channel = String(command.channel || '').toLowerCase()
    const ticker = String(command.ticker || '').trim()
    if (!channel) return error(socket, 'CHANNEL_REQUIRED', 'channel must be `market` or `private`')
    if (!ticker) return error(socket, 'TICKER_REQUIRED', 'ticker is required')
    if (channel !== 'market' && channel !== 'private') return error(socket, 'UNKNOWN_CHANNEL', 'channel must be `market` or `private`')
    const key = `${channel}:${ticker}`
    if (op === 'unsubscribe') {
      if (!subscriptions.delete(key)) return error(socket, 'NOT_SUBSCRIBED', 'no active subscription for that channel and ticker')
      return send(socket, { type: 'unsubscribed', channel, ticker })
    }
    if (subscriptions.has(key)) return send(socket, { type: 'subscribed', channel, ticker, already_subscribed: true })
    if (subscriptions.size >= MAX_SUBSCRIPTIONS) return error(socket, 'SUBSCRIPTION_LIMIT', `at most ${MAX_SUBSCRIPTIONS} subscriptions per connection`)
    if (channel === 'private' && !user) return error(socket, 'UNAUTHENTICATED', 'send {"op":"auth","token":"<jwt>"} (or api_key) first')
    subscriptions.add(key)
    send(socket, { type: 'subscribed', channel, ticker })

    if (channel === 'market') {
      const book = books[ticker] || { bids: [[40, 10]], asks: [[60, 10]] }
      seq += 1
      send(socket, { type: 'market_book_snapshot', ticker, seq, book_seq: seq, bids: book.bids.map(level), asks: book.asks.map(level) })
      // Stream a delta every second while subscribed so the live log has something to show.
      let bookSeq = seq
      const timer = setInterval(() => {
        if (!subscriptions.has(key)) return
        bookSeq += 1
        seq += 1
        const side = Math.random() < 0.5 ? 'BID' : 'ASK'
        const [price_ticks, total] = (side === 'BID' ? book.bids : book.asks)[0]
        const qty_delta = Math.floor(Math.random() * 21) - 10
        send(socket, { type: 'market_book_delta', event_id: `evt-${seq}`, ticker, global_seq: seq, contract_seq: bookSeq, book_seq: bookSeq, book_side: side, side: 1, price_ticks, qty_delta, new_total_qty: Math.max(1, total + qty_delta), new_order_count: 2 })
        if (Math.random() < 0.3) {
          seq += 1
          send(socket, { type: 'market_trade', event_id: `evt-${seq}`, ticker, global_seq: seq, contract_seq: bookSeq, price_ticks: book.asks[0][0], count: 1 + Math.floor(Math.random() * 5), aggressor_side: 1 })
        }
      }, 1000)
      timers.add(timer)
    } else {
      seq += 1
      send(socket, { type: 'private_fill', event_id: `evt-${seq}`, ticker, global_seq: seq, contract_seq: 1, order_id: 'ord-mock-1', role: 'taker', price_ticks: 51, count: 1, aggressor_side: 1 })
    }
  })

  socket.on('close', () => timers.forEach(clearInterval))
})

console.log(`mock gw-ws listening on ws://localhost:${port}/ws  (auth: api_key svx_live_mock or token mock.<user>)`)
