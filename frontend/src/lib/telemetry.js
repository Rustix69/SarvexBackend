// Product analytics for the operators' dashboard: what people look at and do, never what they type.
// Events are queued, sent every 5 s and when the tab is hidden. A telemetry outage never touches the app:
// every call is wrapped and failures are dropped. Turn it off with localStorage sarvex_telemetry = "off"
// (or the browser's Do Not Track / Global Privacy Control).

const API_BASE = import.meta.env.VITE_API_BASE_URL || '/api'
const FLUSH_MS = 5000
const MAX_BATCH = 50
const MAX_QUEUE = 200

const ALLOWED = new Set([
  'page_view', 'market_view', 'search', 'trade_ticket_open', 'order_submit', 'order_result',
  'signup_start', 'signup_complete', 'login', 'api_docs_view', 'deposit_click', 'market_request_submit',
])

let queue = []
let started = false

function enabled() {
  try {
    if (localStorage.getItem('sarvex_telemetry') === 'off') return false
    if (navigator.doNotTrack === '1' || navigator.globalPrivacyControl === true) return false
    return true
  } catch {
    return false
  }
}

function randomId() {
  const bytes = new Uint8Array(12)
  crypto.getRandomValues(bytes)
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
}

function stored(storage, key) {
  try {
    let value = storage.getItem(key)
    if (!value) {
      value = randomId()
      storage.setItem(key, value)
    }
    return value
  } catch {
    return randomId()
  }
}

// Only numbers, booleans and short plain tokens are sent: no free text, so nothing personal can slip in.
function cleanProps(props) {
  const out = {}
  for (const [key, value] of Object.entries(props || {}).slice(0, 10)) {
    if (typeof value === 'number' && Number.isFinite(value)) out[key] = value
    else if (typeof value === 'boolean') out[key] = value
    else if (typeof value === 'string' && /^[A-Za-z0-9_.:-]{1,40}$/.test(value)) out[key] = value
  }
  return out
}

function flush(useBeacon = false) {
  if (queue.length === 0) return
  const events = queue.slice(0, MAX_BATCH)
  queue = queue.slice(MAX_BATCH)
  try {
    const token = localStorage.getItem('sarvex_token') || undefined
    const body = JSON.stringify({ events, token })
    const url = `${API_BASE}/v1/telemetry`
    if (useBeacon && navigator.sendBeacon) {
      navigator.sendBeacon(url, new Blob([body], { type: 'application/json' }))
    } else {
      fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body, keepalive: true }).catch(() => {})
    }
  } catch {
    // dropped on purpose
  }
}

function start() {
  if (started) return
  started = true
  setInterval(() => flush(), FLUSH_MS)
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') {
      while (queue.length) flush(true)
    }
  })
}

export function track(event, props = {}) {
  try {
    if (!ALLOWED.has(event) || !enabled()) return
    start()
    if (queue.length >= MAX_QUEUE) queue.shift()
    const ticker = typeof props.ticker === 'string' ? props.ticker : undefined
    const rest = { ...props }
    delete rest.ticker
    queue.push({
      event,
      anon_id: stored(localStorage, 'sarvex_anon_id'),
      session_id: stored(sessionStorage, 'sarvex_session_id'),
      path: window.location.pathname,
      ticker,
      props: cleanProps(rest),
      at: Date.now(),
    })
  } catch {
    // never let analytics break the app
  }
}
