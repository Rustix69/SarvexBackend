/* eslint-disable react-hooks/set-state-in-effect */
import { Fragment, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import {
  Activity,
  ArrowLeft,
  BarChart3,
  Bookmark,
  CheckCircle2,
  CircleDollarSign,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  LayoutGrid,
  List as ListIcon,
  Clock3,
  Copy,
  Gift,
  KeyRound,
  Link2,
  LockKeyhole,
  Loader2,
  LogOut,
  Mail,
  Plus,
  RefreshCw,
  Share2,
  SlidersHorizontal,
  Search,
  Trash2,
  UserRound,
  X,
} from 'lucide-react'
import { dispose as disposeKlineChart, init as initKlineChart, registerStyles } from 'klinecharts'
import { contractsCatalog } from './contractsCatalog'
import EventLadder from './EventLadder'
import ProbabilityChart from './ProbabilityChart'
import PriceFlowChart from './PriceFlowChart'
import { buildKlineBars, futureMeta, futureConfigurationIssue, futureLimitPriceIssue, parseFutureInput } from './futures'
import MatrixBackdrop from './vendor/MatrixBackdrop'
import { BinaryCard } from './vendor/binary-cards/BinaryMarkets'
import { BINARY_CSS, binaryView } from './vendor/binary-cards/binary-core'
import { LIST_CSS, settleText } from './vendor/futures-cards/cards-core'
import { CARD_CSS } from './vendor/futures-cards/cards-core'
import TradingApiPage from './TradingApiPage'
import CliPage from './CliPage'
import McpPage from './McpPage'
import { binarySideValues, daysUntil, filterPositionRows, sortPositionRows, ordersFilter, POSITION_SORTS } from './portfolioMath'
import LearnPage from './LearnPage'
import { outcomeBook, outcomeQuotes, ticketOrder, ticketPreset } from './outcomeBook'
import './App.css'
import { track } from './lib/telemetry'
import { NotificationBanner, NotificationBell, NotificationToasts } from './NotificationCenter'
import { useNotificationCenter } from './useNotificationCenter'

registerStyles('sarvexKlineTheme', {
  grid: {
    show: true,
    horizontal: { color: '#292b32', style: 'dashed', dashedValue: [2, 2] },
    vertical: { color: '#24262c', style: 'dashed', dashedValue: [2, 2] },
  },
  candle: {
    type: 'candle_solid',
    bar: {
      upColor: '#167f72',
      upBorderColor: '#3fd0c2',
      upWickColor: '#3fd0c2',
      downColor: '#bb3f72',
      downBorderColor: '#ef72a6',
      downWickColor: '#ef72a6',
      noChangeColor: '#8f8d97',
      noChangeBorderColor: '#8f8d97',
      noChangeWickColor: '#8f8d97',
    },
  },
  xAxis: { axisLine: { color: '#383a42' }, tickText: { color: '#777681' } },
  yAxis: { axisLine: { color: '#383a42' }, tickText: { color: '#aaa9b1' } },
  separator: { color: '#292b32' },
})

const API_BASE = import.meta.env.VITE_API_BASE_URL || '/api'
const WS_BASE = import.meta.env.VITE_WS_BASE_URL || (
  API_BASE.startsWith('http')
    ? `${API_BASE.replace(/^http/, 'ws')}/ws`
    : `${window.location.protocol === 'https:' ? 'wss' : 'ws'}://${window.location.hostname}:18082/ws`
)
const DEMO_MAX_ORDER_CENTS = 10000
const LIVE_TRADE_REFRESH_MS = 2500
const LIVE_PAGE_REFRESH_MS = 6000
const MARKET_LIST_REFRESH_MS = 30000
const FILL_PAGE_LIMIT = 500
const FILL_HISTORY_LIMIT = 600
const API_REQUEST_TIMEOUT_MS = 15000
const SCALAR_KIND = 2
const MARKET_SECTIONS = ['Trending', 'Economics', 'Finance', 'Crypto', 'Commodities', 'Climate', 'Geopolitics / Shipping']
const HIDDEN_DEMO_MARKET_TICKERS = new Set([
  'DEMO-INDIA-GDP-Q2-26-7PCT',
  'RBI-JUN26-CUT25',
])
const DEMO_CONTRACT_ASSUMPTIONS = {
  'SX-PRESNOMD-28-{CAND}': 'Will Gavin Newsom be the 2028 Democratic presidential nominee?',
  'SX-TASI-26OCT29-ATM': 'TASI above 11,500 on 29 Oct 2026?',
  'SX-N225-26OCT30-ATM': 'Nikkei above 42,000 on 30 Oct 2026?',
  'SX-TTF-26OCT30-ATM': 'EU gas (TTF) above EUR 35 end-Oct?',
}

function clearStoredSession() {
  localStorage.removeItem('sarvex_token')
  localStorage.removeItem('sarvex_user_id')
  localStorage.removeItem('sarvex_user_email')
  localStorage.removeItem('sarvex_user_name')
}

function tickerFromPath(pathname) {
  const match = /^\/terminal\/([^/]+)/.exec(pathname)
  return match ? decodeURIComponent(match[1]) : ''
}

function viewFromPath(pathname) {
  if (pathname === '/terminal' || pathname.startsWith('/terminal/')) return 'trade'
  if (pathname === '/health') return 'health'
  if (pathname === '/futures') return 'futures'
  if (pathname === '/portfolio') return 'portfolio'
  if (pathname === '/margin') return 'margin'
  if (pathname === '/profile') return 'profile'
  if (pathname === '/trading-api') return 'trading-api'
  if (pathname === '/websocket-playground') return 'websocket-playground'
  if (pathname === '/cli') return 'cli'
  if (pathname === '/mcp') return 'mcp'
  if (pathname === '/requests') return 'requests'
  if (pathname === '/learn' || pathname.startsWith('/learn/')) return 'learn'
  return 'markets' // /discover and anything unknown
}

function pathForView(view) {
  if (view === 'health') return '/health'
  if (view === 'futures') return '/futures'
  if (view === 'portfolio') return '/portfolio'
  if (view === 'margin') return '/margin'
  if (view === 'profile') return '/profile'
  if (view === 'trading-api') return '/trading-api'
  if (view === 'websocket-playground') return '/websocket-playground'
  if (view === 'cli') return '/cli'
  if (view === 'mcp') return '/mcp'
  if (view === 'trade') return '/terminal'
  if (view === 'requests') return '/requests'
  if (view === 'learn') return '/learn'
  return '/discover'
}

function pushViewPath(view) {
  const nextPath = pathForView(view)
  if (view === 'learn' && window.location.pathname.startsWith('/learn')) return
  if (window.location.pathname !== nextPath) {
    window.history.pushState({}, '', nextPath)
  }
}

function App() {
  const [token, setToken] = useState(() => localStorage.getItem('sarvex_token') || '')
  const [account, setAccount] = useState(() => ({
    userId: localStorage.getItem('sarvex_user_id') || '',
    email: localStorage.getItem('sarvex_user_email') || '',
    name: localStorage.getItem('sarvex_user_name') || '',
  }))
  const [markets, setMarkets] = useState([])
  const [futures, setFutures] = useState([])
  const [selectedTicker, setSelectedTicker] = useState(() => tickerFromPath(window.location.pathname))
  const [searchQuery, setSearchQuery] = useState('')
  const [fills, setFills] = useState([])
  const [balance, setBalance] = useState(null)
  const [positions, setPositions] = useState([])
  const [orders, setOrders] = useState([])
  const [history, setHistory] = useState([])
  const [margin, setMargin] = useState(null)
  const [bookMarks, setBookMarks] = useState({})
  const [liveQuotes, setLiveQuotes] = useState({})
  const [pinnedTickers, setPinnedTickers] = useState(() => {
    try {
      const saved = JSON.parse(localStorage.getItem('sarvex_pinned_markets') || '[]')
      return Array.isArray(saved) ? saved.filter((ticker) => typeof ticker === 'string') : []
    } catch {
      return []
    }
  })
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [exitingTickers, setExitingTickers] = useState([])
  const [error, setError] = useState('')
  const [tradeConfirmation, setTradeConfirmation] = useState(null)
  const closeTradeConfirmation = useCallback(() => setTradeConfirmation(null), [])
  const [authOpen, setAuthOpen] = useState(false)
  const [authMode, setAuthMode] = useState('login')
  const [activeView, setActiveView] = useState(() => viewFromPath(window.location.pathname))
  const fillCursorRef = useRef({})
  const orderStatusesRef = useRef(new Map())
  const orderStatusesReadyRef = useRef(false)
  const lastMarketListRefreshRef = useRef(0)
  const marketsRef = useRef([])
  const futuresRef = useRef([])
  const selectedTickerRef = useRef('')
  const activeViewRef = useRef(activeView)

  // Rehydrate the cached browser session after a full page reload. Keep the
  // cached session through transient outages and only clear it when the API
  // explicitly rejects the credential.
  useEffect(() => {
    const storedToken = localStorage.getItem('sarvex_token') || ''
    if (!storedToken) return undefined

    let cancelled = false
    fetch(`${API_BASE}/v1/account/profile`, {
      headers: { Authorization: `Bearer ${storedToken}` },
    })
      .then(async (response) => {
        let body = null
        try {
          body = await response.json()
        } catch {
          // A gateway error may not have a JSON body; preserve the cached
          // session unless the server explicitly says it is unauthorized.
        }
        if (response.status === 401 || response.status === 403) {
          const error = new Error(body?.error?.message || 'Session expired')
          error.status = response.status
          throw error
        }
        if (!response.ok || !body || cancelled) return

        const nextUserId = body.user_id || localStorage.getItem('sarvex_user_id') || ''
        const nextEmail = body.email || localStorage.getItem('sarvex_user_email') || ''
        const nextName = body.name || localStorage.getItem('sarvex_user_name') || nextUserId
        if (nextUserId) localStorage.setItem('sarvex_user_id', nextUserId)
        if (nextEmail) localStorage.setItem('sarvex_user_email', nextEmail)
        if (nextName) localStorage.setItem('sarvex_user_name', nextName)
        setAccount({ userId: nextUserId, email: nextEmail, name: nextName })
      })
      .catch((error) => {
        if (!cancelled && (error.status === 401 || error.status === 403)) {
          clearStoredSession()
          setToken('')
          setAccount({ userId: '', email: '', name: '' })
        }
      })

    return () => {
      cancelled = true
    }
  }, [])

  // Keyed by content so the 30 s market-list refresh does not hand the socket effect a new array (and a reconnect) when
  // the set of tickers has not changed.
  const streamTickersKey = useMemo(
    () => [...new Set([...markets, ...futures]
      .filter((market) => !market.catalogOnly)
      .map((market) => market.ticker))].sort().join('|'),
    [futures, markets],
  )
  const streamTickers = useMemo(() => (streamTickersKey ? streamTickersKey.split('|') : []), [streamTickersKey])

  const selectedMarket = useMemo(
    () => [...markets, ...futures].find((market) => market.ticker === selectedTicker),
    [futures, markets, selectedTicker],
  )
  const selectedIsFuture = isFutureMarket(selectedMarket)
  const marketPrices = useMemo(() => {
    const prices = {}
    ;[...markets, ...futures].forEach((market) => {
      prices[market.ticker] = impliedPrice(market, fills)
    })
    return { ...prices, ...bookMarks, ...liveQuotes }
  }, [bookMarks, fills, futures, liveQuotes, markets])
  const marketByTicker = useMemo(() => {
    const byTicker = {}
    ;[...markets, ...futures].forEach((market) => {
      byTicker[market.ticker] = market
    })
    return byTicker
  }, [futures, markets])
  const selectedPosition = useMemo(
    () => positions.find((position) => position.ticker === selectedTicker),
    [positions, selectedTicker],
  )

  const authed = Boolean(token)

  const togglePinnedTicker = useCallback((ticker) => {
    setPinnedTickers((current) => {
      const next = current.includes(ticker)
        ? current.filter((item) => item !== ticker)
        : [...current, ticker]
      localStorage.setItem('sarvex_pinned_markets', JSON.stringify(next))
      return next
    })
  }, [])

  const api = useCallback(
    async (path, options = {}) => {
      const { auth = true, headers: optionHeaders = {}, ...fetchOptions } = options
      const headers = { ...optionHeaders }
      if (fetchOptions.body && !Object.keys(headers).some((key) => key.toLowerCase() === 'content-type')) {
        headers['Content-Type'] = 'application/json'
      }
      if (auth && token) headers.Authorization = `Bearer ${token}`
      const controller = new AbortController()
      const timeoutId = window.setTimeout(() => controller.abort(), API_REQUEST_TIMEOUT_MS)
      let response
      try {
        response = await fetch(`${API_BASE}${path}`, { ...fetchOptions, headers, signal: controller.signal })
      } catch (error) {
        if (error.name === 'AbortError') throw new Error(`Request timed out after ${API_REQUEST_TIMEOUT_MS / 1000}s`, { cause: error })
        throw error
      } finally {
        window.clearTimeout(timeoutId)
      }
      const text = await response.text()
      let body
      try {
        body = text ? JSON.parse(text) : null
      } catch {
        body = text ? { message: text } : null
      }
      if (!response.ok) {
        const message = body?.error?.message || body?.message || `Request failed: ${response.status}`
        throw new Error(message)
      }
      return body
    },
    [token],
  )
  const notificationCenter = useNotificationCenter({ api, token, wsBase: WS_BASE })

  const authenticate = useCallback(
    async ({ mode, userId, email, name, password, credential }) => {
      setBusy(true)
      setError('')
      try {
        const payload = mode === 'google'
          ? { credential }
          : mode === 'register'
            ? { user_id: userId, email, name, password }
            : email.includes('@') ? { email, password } : { user_id: userId, password }
        // Authentication intentionally has no client-side timeout; the auth
        // service may take longer while creating or verifying an account.
        const body = await fetch(`${API_BASE}/v1/auth/${mode === 'google' ? 'google' : mode === 'register' ? 'register' : 'login'}`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        }).then(async (response) => {
          const data = await response.json()
          if (!response.ok) throw new Error(data?.error?.message || (mode === 'register' ? 'Account creation failed' : 'Login failed'))
          return data
        })
        const nextUserId = body.user_id || userId || email
        const nextEmail = body.email || email
        const nextName = body.name || name || userId || email
        localStorage.setItem('sarvex_token', body.token)
        localStorage.setItem('sarvex_user_id', nextUserId)
        if (nextEmail) localStorage.setItem('sarvex_user_email', nextEmail)
        localStorage.setItem('sarvex_user_name', nextName)
        setAccount({ userId: nextUserId, email: nextEmail, name: nextName })
        setToken(body.token)
        setAuthOpen(false)
        track(mode === 'register' || body.created ? 'signup_complete' : 'login')
      } catch (err) {
        setError(err.message)
      } finally {
        setBusy(false)
      }
    },
    [],
  )

  const logout = useCallback(() => {
    clearStoredSession()
    setToken('')
    setAccount({ userId: '', email: '', name: '' })
    setBalance(null)
    setPositions([])
    setOrders([])
    setHistory([])
    setActiveView('markets')
    pushViewPath('markets')
  }, [])

  const openAuth = useCallback((mode = 'login') => {
    setAuthMode(mode)
    setAuthOpen(true)
    setError('')
    if (mode === 'register') track('signup_start')
  }, [])

  const fetchMarketFills = useCallback(async (ticker) => {
    let cursor = fillCursorRef.current[ticker] || ''
    const query = new URLSearchParams({ limit: String(FILL_PAGE_LIMIT) })
    if (cursor) query.set('cursor', cursor)
    const body = await api(`/v1/markets/${ticker}/fills?${query.toString()}`, { auth: false })
    const incoming = body?.fills || []

    const maxSeq = incoming.reduce((max, fill) => Math.max(max, fillSeq(fill)), Number(fillCursorRef.current[ticker] || 0))
    if (maxSeq > 0) fillCursorRef.current[ticker] = String(maxSeq)
    return incoming
  }, [api])

  // Public reads for the probability chart (candles, events, results); separate from the fill cursor.
  const orderbook = useLiveOrderBook(selectedTicker, api)
  const getPublic = useCallback((path) => api(path, { auth: false }), [api])

  const refreshPublic = useCallback(async ({ refreshMarkets = false } = {}) => {
    setError('')
    let nextMarkets = marketsRef.current
    let nextFutures = futuresRef.current
    const shouldRefreshMarkets = refreshMarkets || !nextMarkets.length || !nextFutures.length || Date.now() - lastMarketListRefreshRef.current > MARKET_LIST_REFRESH_MS
    if (shouldRefreshMarkets) {
      // The refdata API permits up to 200 contracts; load the complete MVP
      // catalog so cards are not incorrectly treated as catalog-only.
      const marketBody = await api('/v1/markets?state=OPEN&limit=200', { auth: false })
      const liveContracts = marketBody?.contracts || []
      const catalogContracts = contractsCatalog.map(catalogMarket)
      const liveByTicker = new Map(liveContracts.map((market) => [market.ticker, market]))
      const mergedCatalog = catalogContracts
        .map((market) => ({ ...market, ...(liveByTicker.get(market.ticker) || {}), catalogOnly: !liveByTicker.has(market.ticker) }))
      const catalogTickers = new Set(catalogContracts.map((market) => market.ticker))
      const liveOnlyContracts = liveContracts
        .filter((market) => !catalogTickers.has(market.ticker))
        .map((market) => ({ ...market, ...workbookMetadata(market), catalogOnly: false }))
      const mergedContracts = [...mergedCatalog, ...liveOnlyContracts]
        .map(resolveDemoContractQuestion)
      const nonSportsContracts = mergedContracts.filter((market) => !isSportsMarket(market))
      nextMarkets = nonSportsContracts
        .filter((market) => !isFutureMarket(market) && !HIDDEN_DEMO_MARKET_TICKERS.has(market.ticker))
      nextFutures = nonSportsContracts.filter((market) => isFutureMarket(market))
      marketsRef.current = nextMarkets
      futuresRef.current = nextFutures
      lastMarketListRefreshRef.current = Date.now()
      setMarkets(nextMarkets)
      setFutures(nextFutures)
    }
    const visibleContracts = [...nextMarkets, ...nextFutures]
    const liveTickers = new Set(visibleContracts.filter((market) => !market.catalogOnly).map((market) => market.ticker))
    const ticker = liveTickers.has(selectedTickerRef.current) ? selectedTickerRef.current : [...liveTickers][0]
    const liveVisibleContracts = visibleContracts.filter((market) => liveTickers.has(market.ticker))
    const fillContracts = ticker
      ? liveVisibleContracts.filter((market) => market.ticker === ticker)
      : liveVisibleContracts.slice(0, 12)
    const fillsByMarket = await Promise.all(fillContracts.map((market) => fetchMarketFills(market.ticker).catch(() => [])))
    const incomingFills = fillsByMarket.flat()
    setFills((current) => mergeRecentFills(current, incomingFills, visibleContracts.map((market) => market.ticker)))
  }, [api, fetchMarketFills])

  const refreshBookMarks = useCallback(async (nextPositions = [], nextOrders = []) => {
    const tickers = new Set()
    nextPositions.forEach((position) => {
      if (position?.ticker && positionQty(position) !== 0) tickers.add(position.ticker)
    })
    nextOrders.forEach((order) => {
      if (order?.ticker && activeOrderStatus(order.status)) tickers.add(order.ticker)
    })
    if (!tickers.size) {
      setBookMarks({})
      return
    }

    const entries = await Promise.all([...tickers].map(async (ticker) => {
      const book = await api(`/v1/markets/${ticker}/orderbook?depth=1`, { auth: false })
      const bid = Number(book?.bids?.[0]?.price_ticks || book?.bids?.[0]?.priceTicks || 0)
      const ask = Number(book?.asks?.[0]?.price_ticks || book?.asks?.[0]?.priceTicks || 0)
      const mark = midpoint(bid, ask) || ask || bid || 0
      return [ticker, mark]
    }))
    setBookMarks(Object.fromEntries(entries.filter(([, mark]) => mark > 0)))
  }, [api])

  const refreshPrivate = useCallback(async () => {
    if (!token) return
    const [balanceBody, positionsBody, ordersBody] = await Promise.all([
      api('/v1/account/balance'),
      api('/v1/positions?include_closed=true'),
      api('/v1/orders?limit=500'),
    ])
    const nextPositions = positionsBody?.positions || []
    const nextOrders = ordersBody?.orders || []
    setBalance(balanceBody)
    setPositions(nextPositions)
    setOrders(nextOrders)
    refreshBookMarks(nextPositions, nextOrders).catch(() => {})

    // Ledger history is useful context, but it should not block the account
    // summary when the append-only ledger is under load.
    api('/v1/account/history?limit=100')
      .then((historyBody) => setHistory(historyBody?.entries || []))
      .catch(() => {})

    // Cross-margin summary is optional: older gateways do not serve it, so a failure just
    // hides the panel.
    api('/v1/account/margin')
      .then((marginBody) => setMargin(marginBody))
      .catch(() => setMargin(null))
  }, [api, refreshBookMarks, token])

  const refreshAll = useCallback(async () => {
    setLoading(true)
    try {
      await refreshPublic({ refreshMarkets: true })
      await refreshPrivate()
    } catch (err) {
      setError(err.message)
    } finally {
      setLoading(false)
    }
  }, [refreshPrivate, refreshPublic])

  useEffect(() => {
    refreshAll()
  }, [refreshAll])

  useEffect(() => {
    marketsRef.current = markets
  }, [markets])

  useEffect(() => {
    futuresRef.current = futures
  }, [futures])

  useEffect(() => {
    selectedTickerRef.current = selectedTicker
    if (selectedTicker) refreshPublic().catch((err) => setError(err.message))
  }, [refreshPublic, selectedTicker])

  // Product analytics (see lib/telemetry.js): which screen and which market people look at.
  useEffect(() => {
    track('page_view', { view: activeView })
    if (activeView === 'trading-api' || activeView === 'cli' || activeView === 'mcp' || activeView === 'websocket-playground') track('api_docs_view', { view: activeView })
  }, [activeView])
  useEffect(() => {
    if (activeView === 'trade' && selectedTicker) track('market_view', { ticker: selectedTicker })
  }, [activeView, selectedTicker])
  useEffect(() => {
    const length = searchQuery.trim().length
    if (!length) return undefined
    const timer = setTimeout(() => track('search', { query_length: length }), 1200)
    return () => clearTimeout(timer)
  }, [searchQuery])

  useEffect(() => {
    activeViewRef.current = activeView
  }, [activeView])

  useEffect(() => {
    if (!streamTickers.length || typeof WebSocket === 'undefined') return undefined

    let socket
    let retryTimer
    let retryDelay = 3000
    let stopped = false
    const books = new Map()
    const tickerSet = new Set(streamTickers)
    const snapshotQueue = []
    const snapshotQueued = new Set()
    const snapshotInFlight = new Set()
    const snapshotWorkers = 6
    let activeSnapshots = 0

    const publishMark = (ticker, book) => {
      const bids = [...book.bids.entries()].filter(([, qty]) => qty > 0).sort((a, b) => b[0] - a[0])
      const asks = [...book.asks.entries()].filter(([, qty]) => qty > 0).sort((a, b) => a[0] - b[0])
      const bid = bids[0]?.[0] || 0
      const ask = asks[0]?.[0] || 0
      const mark = midpoint(bid, ask) || ask || bid || 0
      if (mark) setLiveQuotes((current) => current[ticker] === mark ? current : { ...current, [ticker]: mark })
    }

    const pumpSnapshots = () => {
      while (!stopped && activeSnapshots < snapshotWorkers && snapshotQueue.length) {
        const ticker = snapshotQueue.shift()
        snapshotQueued.delete(ticker)
        if (snapshotInFlight.has(ticker)) continue
        snapshotInFlight.add(ticker)
        activeSnapshots += 1
        api(`/v1/markets/${ticker}/orderbook?depth=12`, { auth: false })
          .then((snapshot) => {
            if (stopped) return
            const book = {
              seq: Number(snapshot?.seq || 0),
              bids: new Map((snapshot?.bids || []).map((level) => [Number(level.price_ticks ?? level.priceTicks), Number(level.total_qty ?? level.totalQty)])),
              asks: new Map((snapshot?.asks || []).map((level) => [Number(level.price_ticks ?? level.priceTicks), Number(level.total_qty ?? level.totalQty)])),
            }
            books.set(ticker, book)
            publishMark(ticker, book)
          })
          .catch(() => {
            // REST polling remains the fallback if stream resynchronization fails.
          })
          .finally(() => {
            snapshotInFlight.delete(ticker)
            activeSnapshots -= 1
            pumpSnapshots()
          })
      }
    }

    const loadSnapshot = (ticker) => {
      if (stopped || books.has(ticker) || snapshotQueued.has(ticker) || snapshotInFlight.has(ticker)) return
      snapshotQueued.add(ticker)
      snapshotQueue.push(ticker)
      pumpSnapshots()
    }

    const discardQueuedSnapshots = () => {
      snapshotQueue.length = 0
      snapshotQueued.clear()
    }

    const handleMessage = (message) => {
      if (!message || !tickerSet.has(message.ticker)) return
      if (message.type === 'market_book_snapshot') {
        const book = {
          seq: Number(message.seq || 0),
          bids: new Map((message.bids || []).map((level) => [Number(level.price_ticks ?? level.priceTicks), Number(level.total_qty ?? level.totalQty)])),
          asks: new Map((message.asks || []).map((level) => [Number(level.price_ticks ?? level.priceTicks), Number(level.total_qty ?? level.totalQty)])),
        }
        books.set(message.ticker, book)
        publishMark(message.ticker, book)
        return
      }
      if (message.type !== 'market_book_delta') return

      const book = books.get(message.ticker)
      if (!book) {
        loadSnapshot(message.ticker)
        return
      }
      const sequence = Number(message.contract_seq || 0)
      if (sequence && book.seq && sequence <= book.seq) return
      if (sequence && book.seq && sequence > book.seq + 1) {
        loadSnapshot(message.ticker)
        return
      }
      const side = Number(message.side)
      const levels = side === 1 || side === 3 ? book.bids : side === 2 || side === 4 ? book.asks : null
      const price = Number(message.price_ticks || 0)
      if (!levels || !price) return
      const quantity = Number(message.new_total_qty || 0)
      if (quantity > 0) levels.set(price, quantity)
      else levels.delete(price)
      book.seq = sequence || book.seq
      publishMark(message.ticker, book)
    }

    const connect = () => {
      if (stopped) return
      socket = new WebSocket(WS_BASE)
      socket.onopen = () => {
        retryDelay = 3000
        streamTickers.forEach((ticker) => socket.send(JSON.stringify({ op: 'subscribe', channel: 'market', ticker })))
      }
      socket.onmessage = (event) => {
        try {
          handleMessage(JSON.parse(event.data))
        } catch {
          // Ignore malformed stream messages and keep the connection alive.
        }
      }
      socket.onerror = () => socket.close()
      socket.onclose = () => {
        if (!stopped) {
          retryTimer = window.setTimeout(connect, retryDelay)
          retryDelay = Math.min(retryDelay * 2, 30000)
        }
      }
    }

    setLiveQuotes((current) => Object.fromEntries(Object.entries(current).filter(([ticker]) => tickerSet.has(ticker))))
    connect()
    return () => {
      stopped = true
      discardQueuedSnapshots()
      window.clearTimeout(retryTimer)
      socket?.close()
    }
  }, [api, streamTickers])

  useEffect(() => {
    if (activeView !== 'trade' || selectedTicker) return
    const first = markets[0]?.ticker || futures[0]?.ticker
    if (!first) return
    setSelectedTicker(first)
    window.history.replaceState({}, '', `/terminal/${encodeURIComponent(first)}`)
  }, [activeView, selectedTicker, markets, futures])

  useEffect(() => {
    const onPopState = () => {
      setSelectedTicker(tickerFromPath(window.location.pathname))
      setActiveView(viewFromPath(window.location.pathname))
    }
    window.addEventListener('popstate', onPopState)
    return () => window.removeEventListener('popstate', onPopState)
  }, [])

  useEffect(() => {
    const refresh = () => {
      refreshPublic().catch((err) => setError(err.message))
      refreshPrivate().catch(() => {})
    }
    // Skip polling while the tab is hidden and catch up as soon as it is visible again.
    const interval = setInterval(() => {
      if (typeof document !== 'undefined' && document.hidden) return
      refresh()
    }, activeView === 'trade' ? LIVE_TRADE_REFRESH_MS : LIVE_PAGE_REFRESH_MS)
    const onVisible = () => { if (!document.hidden) refresh() }
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      clearInterval(interval)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [activeView, refreshPrivate, refreshPublic])

  useEffect(() => {
    if (!orders.length) return
    const nextStatuses = new Map()
    if (!orderStatusesReadyRef.current) {
      orders.forEach((order) => nextStatuses.set(order.order_id || order.orderId || order.client_order_id || order.clientOrderId, order))
      orderStatusesRef.current = nextStatuses
      orderStatusesReadyRef.current = true
      return
    }

    orders.forEach((order) => {
      const key = order.order_id || order.orderId || order.client_order_id || order.clientOrderId
      const previous = orderStatusesRef.current.get(key)
      const currentStatus = orderStatusLabel(order.status)
      const filledCount = Number(order.filled_count ?? order.filledCount ?? 0)
      const totalCount = Number(order.count || 0)
      const nowFilled = currentStatus === 'Filled' || (totalCount > 0 && filledCount >= totalCount)
      const wasOpen = previous && ['Open', 'Partial', 'Pending'].includes(orderStatusLabel(previous.status))
      if (key && wasOpen && nowFilled && orderStatusLabel(previous.status) !== 'Filled') {
        setTradeConfirmation(buildTradeConfirmation(order))
      }
      if (key) nextStatuses.set(key, order)
    })
    orderStatusesRef.current = nextStatuses
  }, [orders])

  const handleMarketSelect = (ticker) => {
    setSelectedTicker(ticker)
    setActiveView('trade')
    const terminalPath = `/terminal/${encodeURIComponent(ticker)}`
    if (window.location.pathname !== terminalPath) window.history.pushState({}, '', terminalPath)
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  const handleMarketsNav = () => {
    setSelectedTicker('')
    setActiveView('markets')
    pushViewPath('markets')
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  const handleViewNav = (view) => {
    setSelectedTicker('')
    setActiveView(view)
    pushViewPath(view)
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  const handleDeposit = async () => {
    track('deposit_click')
    setBusy(true)
    setError('')
    try {
      await api('/v1/demo/deposits/credit', {
        method: 'POST',
        headers: {
          'Idempotency-Key': `deposit-${Date.now()}-${Math.random().toString(16).slice(2)}`,
        },
        body: JSON.stringify({ amount_usdc: 10000, note: 'frontend quick fund' }),
      })
      await refreshPrivate()
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  const handleExitPosition = async (position, limitTicks, exitCount) => {
    const ticker = position?.ticker
    const qty = positionQty(position)
    if (!ticker || !qty) return false

    setBusy(true)
    setError('')
    try {
      const market = marketByTicker[ticker]
      const scalar = isFutureMarket(market)
      const action = qty > 0 ? 'SELL' : 'BUY'
      let priceTicks = Number(limitTicks || 0)
      if (!priceTicks) {
        const book = await api(`/v1/markets/${ticker}/orderbook?depth=1`)
        const bestBid = Number(book?.bids?.[0]?.price_ticks || book?.bids?.[0]?.priceTicks || 0)
        const bestAsk = Number(book?.asks?.[0]?.price_ticks || book?.asks?.[0]?.priceTicks || 0)
        priceTicks = action === 'SELL' ? bestBid : bestAsk
      }
      if (!priceTicks) throw new Error(`No exit liquidity available for ${ticker}`)

      let remaining = Math.min(Math.abs(qty), Math.floor(Number(exitCount)) || Math.abs(qty))
      const maxChunk = scalar ? remaining : maxExitOrderCount(action, priceTicks)
      let chunkIndex = 0

      while (remaining > 0) {
        const count = Math.min(remaining, maxChunk)
        const id = `exit-${Date.now()}-${chunkIndex}-${Math.random().toString(16).slice(2)}`
        const payload = {
          client_order_id: id,
          ticker,
          side: scalar ? 'LONG' : 'YES',
          action,
          price_ticks: scalar ? clampFutureTicks(market, priceTicks) : Math.max(1, Math.min(99, Math.round(priceTicks))),
          count,
          tif: 'GTC',
          reduce_only: true,
        }
        const result = await api('/v1/orders', {
          method: 'POST',
          headers: { 'Idempotency-Key': id },
          body: JSON.stringify(payload),
        })
        const rejected = orderRejectMessage(result)
        if (rejected) throw new Error(rejected)
        remaining -= count
        chunkIndex += 1
        if (remaining <= 0 && (limitTicks || exitCount)) setTradeConfirmation(buildTradeConfirmation(result?.order || result, payload))
      }

      await refreshAll()
      watchExit(ticker, qty)
      return true
    } catch (err) {
      setError(err.message)
      return false
    } finally {
      setBusy(false)
    }
  }

  // The position row is updated a little after the fill (fills are applied asynchronously), so keep the Exit button locked and
  // poll until the quantity changes; otherwise a second click would flip the position the other way.
  const watchExit = (ticker, startQty) => {
    setExitingTickers((current) => [...current, ticker])
    const startedAt = Date.now()
    const poll = async () => {
      try {
        while (Date.now() - startedAt < 45000) {
          await new Promise((resolve) => window.setTimeout(resolve, 1500))
          const body = await api('/v1/positions?include_closed=true')
          const list = body?.positions || []
          setPositions(list)
          const row = list.find((item) => item.ticker === ticker)
          if ((row ? positionQty(row) : 0) !== startQty) break
        }
      } catch {
        // the regular refresh picks it up
      } finally {
        setExitingTickers((current) => current.filter((item) => item !== ticker))
        refreshPrivate().catch(() => {})
      }
    }
    poll()
  }

  const handleCancelOrder = async (order) => {
    const orderId = order?.order_id || order?.orderId
    if (!orderId) return
    setBusy(true)
    setError('')
    try {
      const id = `cancel-${Date.now()}-${Math.random().toString(16).slice(2)}`
      const result = await api(`/v1/orders/${encodeURIComponent(orderId)}/cancel`, {
        method: 'POST',
        headers: { 'Idempotency-Key': id },
        body: JSON.stringify({}),
      })
      const rejected = orderRejectMessage(result)
      if (rejected) throw new Error(rejected)
      await refreshAll()
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  const executeTrade = useCallback(async (payload) => {
    setBusy(true)
    setError('')
    try {
      track('order_submit', { ticker: payload.ticker, action: String(payload.action || ''), tif: String(payload.tif || '') })
      const result = await api('/v1/orders', {
        method: 'POST',
        headers: { 'Idempotency-Key': payload.client_order_id },
        body: JSON.stringify(payload),
      })
      const rejected = orderRejectMessage(result)
      if (rejected) throw new Error(rejected)
      track('order_result', { ticker: payload.ticker, status: String(result?.order?.status || result?.status || 'ok') })
      setTradeConfirmation(buildTradeConfirmation(result?.order || result, payload))
      await refreshAll()
    } catch (err) {
      track('order_result', { ticker: payload.ticker, status: 'error' })
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }, [api, refreshAll])

  const selectedUser = {
    label: account.name || account.userId || 'Account',
    email: account.email,
  }
  const selectedFills = selectedMarket ? fills.filter((fill) => fill.ticker === selectedMarket.ticker) : []

  // Where a notification link goes: a contract, the first contract of an event or series, the Requests page or a web page.
  const openNotificationLink = (link) => {
    if (!link?.ref && link?.kind !== 'REQUESTS') return
    const all = [...markets, ...futures]
    if (link.kind === 'MARKET') handleMarketSelect(link.ref)
    else if (link.kind === 'EVENT' || link.kind === 'SERIES') {
      const field = link.kind === 'EVENT' ? 'event_ticker' : 'series_ticker'
      const match = all.find((m) => m[field] === link.ref) || all.find((m) => String(m.ticker || '').includes(`-${link.ref}`) || String(m.ticker || '').includes(`${link.ref}-`))
      if (match) handleMarketSelect(match.ticker)
      else handleMarketsNav()
    } else if (link.kind === 'REQUEST' || link.kind === 'REQUESTS') handleViewNav('requests')
    else if (link.kind === 'URL' && /^https?:\/\//.test(link.ref)) window.open(link.ref, '_blank', 'noopener,noreferrer')
  }

  return (
    <div className="sarvex-shell">
      <TopNav
        selectedUser={selectedUser}
        token={token}
        busy={busy}
        onLogin={openAuth}
        onLogout={logout}
        onProfile={() => handleViewNav('profile')}
        onMarkets={handleMarketsNav}
        searchQuery={searchQuery}
        onSearchChange={setSearchQuery}
        searchMarkets={[...markets, ...futures]}
        onSelectMarket={(ticker) => {
          setSearchQuery('')
          handleMarketSelect(ticker)
        }}
        onTerminal={() => {
          const ticker = selectedTickerRef.current || marketsRef.current[0]?.ticker || futuresRef.current[0]?.ticker
          if (ticker) handleMarketSelect(ticker)
          else handleMarketsNav()
        }}
        onNavigateView={handleViewNav}
        activeView={activeView}
        notifications={notificationCenter}
        onOpenNotificationLink={openNotificationLink}
      />
      <NotificationBanner center={notificationCenter} onOpenLink={openNotificationLink} />
      <NotificationToasts center={notificationCenter} onOpenLink={openNotificationLink} />

      {error && <div className="notice error">{error}</div>}

      {activeView === 'profile' ? (
        <ProfilePage api={api} account={account} onLogout={logout} />
      ) : activeView === 'trading-api' ? (
        <TradingApiPage key="trading-api" baseUrl={API_BASE} token={token} />
      ) : activeView === 'cli' ? (
        <CliPage key="cli" />
      ) : activeView === 'mcp' ? (
        <McpPage key="mcp" />
      ) : activeView === 'learn' ? (
        <LearnPage onStartTrading={handleMarketsNav} />
      ) : activeView === 'websocket-playground' ? (
        <TradingApiPage key="websocket-playground" baseUrl={API_BASE} token={token} initialItemId="ws-playground" />
      ) : activeView === 'trade' && selectedMarket && selectedIsFuture ? (
        <FutureDetail
          market={selectedMarket}
          watchlist={futures}
          watchlistFills={fills}
          onSelect={handleMarketSelect}
          pinnedTickers={pinnedTickers}
          onTogglePin={togglePinnedTicker}
          orderbook={orderbook}
          fills={selectedFills}
          position={selectedPosition}
          authed={authed}
          busy={busy}
          onBack={() => handleViewNav('futures')}
          onTrade={executeTrade}
          account={{ authed, balance, positions, orders, margin, marketPrices, marketByTicker, onSelectMarket: handleMarketSelect, onCancelOrder: handleCancelOrder }}
        />
      ) : activeView === 'trade' && selectedMarket ? (
        <MarketDetail
          market={selectedMarket}
          watchlist={markets}
          marketPrices={marketPrices}
          getPublic={getPublic}
          onSelect={handleMarketSelect}
          pinnedTickers={pinnedTickers}
          onTogglePin={togglePinnedTicker}
          orderbook={orderbook}
          fills={selectedFills}
          position={selectedPosition}
          authed={authed}
          busy={busy}
          onBack={handleMarketsNav}
          onTrade={executeTrade}
          account={{ authed, balance, positions, orders, margin, marketPrices, marketByTicker, onSelectMarket: handleMarketSelect, onCancelOrder: handleCancelOrder }}
        />
      ) : activeView === 'portfolio' ? (
        <PortfolioPage
          balance={balance}
          authed={authed}
          busy={busy}
          positions={positions}
          orders={orders}
          history={history}
          margin={margin}
          marketPrices={marketPrices}
          marketByTicker={marketByTicker}
          selectedUser={selectedUser}
          onDeposit={handleDeposit}
          onRefresh={refreshPrivate}
          onExitPosition={handleExitPosition}
          exitingTickers={exitingTickers}
          onCancelOrder={handleCancelOrder}
          onSelectMarket={handleMarketSelect}
        />
      ) : activeView === 'requests' ? (
        <RequestsPage api={api} authed={authed} onLogin={openAuth} onSelect={handleMarketSelect} onBack={() => handleViewNav('markets')} onOpenVotes={() => notificationCenter.openPanel('votes')} />
      ) : activeView === 'margin' ? (
        <MarginPage margin={margin} authed={authed} />
      ) : activeView === 'health' ? (
        <HealthPage api={api} />
      ) : activeView === 'futures' ? (
        <FuturesDashboard
          loading={loading}
          futures={futures}
          fills={fills}
          marketPrices={marketPrices}
          onSelect={handleMarketSelect}
          searchQuery={searchQuery}
        />
      ) : (
        <MarketDashboard
          loading={loading}
          markets={markets}
          fills={fills}
          marketPrices={marketPrices}
          onSelect={handleMarketSelect}
          searchQuery={searchQuery}
          api={api}
          authed={authed}
          onLogin={openAuth}
          onOpenRequests={() => handleViewNav('requests')}
        />
      )}
      {authOpen ? <AuthDialog mode={authMode} busy={busy} error={error} onClose={() => setAuthOpen(false)} onModeChange={setAuthMode} onSubmit={authenticate} /> : null}
      {tradeConfirmation ? <TradeConfirmation confirmation={tradeConfirmation} onClose={closeTradeConfirmation} /> : null}
    </div>
  )
}

const DOCS_ITEMS = [
  ['trading-api', 'Trading API', 'REST reference and live request tester'],
  ['websocket-playground', 'WebSocket Playground', 'Stream live books and fills'],
  ['cli', 'CLI', 'Trade from your terminal or connect an AI agent'],
  ['mcp', 'MCP', 'Connect Claude, ChatGPT and other AI tools'],
]

function DocsMenu({ activeView, onNavigateView }) {
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState({ left: 0, top: 0 })
  const buttonRef = useRef(null)
  const menuRef = useRef(null)
  const active = DOCS_ITEMS.some(([id]) => id === activeView)

  const toggle = () => {
    if (!open && buttonRef.current) {
      const rect = buttonRef.current.getBoundingClientRect()
      setPos({ left: Math.max(8, Math.min(rect.left, window.innerWidth - 276)), top: rect.bottom })
    }
    setOpen((value) => !value)
  }

  useEffect(() => {
    if (!open) return undefined
    const close = (event) => {
      if (event.type === 'keydown') { if (event.key === 'Escape') setOpen(false); return }
      if (buttonRef.current?.contains(event.target) || menuRef.current?.contains(event.target)) return
      setOpen(false)
    }
    const dismiss = () => setOpen(false)
    document.addEventListener('mousedown', close)
    document.addEventListener('keydown', close)
    window.addEventListener('resize', dismiss)
    window.addEventListener('scroll', dismiss, true)
    return () => {
      document.removeEventListener('mousedown', close)
      document.removeEventListener('keydown', close)
      window.removeEventListener('resize', dismiss)
      window.removeEventListener('scroll', dismiss, true)
    }
  }, [open])

  return (
    <>
      <button
        ref={buttonRef}
        className={active ? 'nav-link nav-docs active' : 'nav-link nav-docs'}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={toggle}
      >
        Docs <ChevronDown size={12} />
      </button>
      {open ? createPortal(
        <div className="docs-menu" role="menu" ref={menuRef} style={{ left: pos.left, top: pos.top }}>
          {DOCS_ITEMS.map(([id, label, hint]) => (
            <button
              key={id}
              type="button"
              role="menuitem"
              className={activeView === id ? 'docs-item active' : 'docs-item'}
              onClick={() => { setOpen(false); onNavigateView(id) }}
            >
              <strong>{label}</strong>
              <small>{hint}</small>
            </button>
          ))}
        </div>,
        document.body,
      ) : null}
    </>
  )
}

function TopNav({ selectedUser, token, busy, onLogin, onLogout, onProfile, onMarkets, onTerminal, onNavigateView, activeView, searchQuery, onSearchChange, searchMarkets, onSelectMarket, notifications, onOpenNotificationLink }) {
  const normalizedQuery = searchQuery.trim().toLowerCase()
  const searchResults = normalizedQuery
    ? searchMarkets.filter((market) => marketMatchesSearch(market, normalizedQuery)).slice(0, 6)
    : []

  const handleSearchKeyDown = (event) => {
    if (event.key === 'Escape') onSearchChange('')
    if (event.key === 'Enter' && searchResults[0]) onSelectMarket(searchResults[0].ticker)
  }

  return (
    <header className="topbar">
      <button className="brand" type="button" onClick={() => window.location.assign('/')}>
        <img className="brand-company-logo" src="/logo.png" alt="SarvaEX logo" />
        <span>SarvaEX</span>
      </button>
      <div className="topbar-center">
        <div className="global-search-wrap">
          <label className="global-search"><Search size={15} /><input value={searchQuery} onChange={(event) => onSearchChange(event.target.value)} onKeyDown={handleSearchKeyDown} placeholder="Search" aria-label="Search markets" /><kbd>/</kbd></label>
          {normalizedQuery ? (
            <div className="search-results" role="listbox" aria-label="Search results">
              {searchResults.length ? searchResults.map((market) => (
                <button className="search-result" type="button" key={market.ticker} onClick={() => onSelectMarket(market.ticker)}>
                  <span>{market.question || market.underlying || market.ticker}</span>
                  <small>{market.ticker}</small>
                </button>
              )) : <div className="search-empty">No markets found</div>}
            </div>
          ) : null}
        </div>
        <nav className="main-nav">
          <button className={activeView === 'markets' ? 'nav-link active' : 'nav-link'} type="button" onClick={onMarkets}>Discover</button>
          <button className={activeView === 'futures' ? 'nav-link active' : 'nav-link'} type="button" onClick={() => onNavigateView('futures')}>Futures</button>
          <button className={activeView === 'trade' ? 'nav-link active' : 'nav-link'} type="button" onClick={onTerminal}>Terminal</button>
          <button className={activeView === 'portfolio' ? 'nav-link active' : 'nav-link'} type="button" onClick={() => onNavigateView('portfolio')}>Portfolio</button>
          <button className={activeView === 'margin' ? 'nav-link active' : 'nav-link'} type="button" onClick={() => onNavigateView('margin')}>Margin</button>
          <button className={activeView === 'requests' ? 'nav-link active' : 'nav-link'} type="button" onClick={() => onNavigateView('requests')}>Requests</button>
          <button className={activeView === 'learn' ? 'nav-link active' : 'nav-link'} type="button" onClick={() => onNavigateView('learn')}>Education</button>
          <DocsMenu activeView={activeView} onNavigateView={onNavigateView} />
        </nav>
      </div>
      <div className="user-cluster">
        <NotificationBell center={notifications} onOpenLink={onOpenNotificationLink} onLogin={onLogin} onOpenRequests={() => onNavigateView('requests')} />
        {token ? (
          <>
            <button className="account-icon" type="button" title={`${selectedUser.label} profile`} aria-label="Open profile" onClick={onProfile}><UserRound size={17} /></button>
            <button className="logout-btn" type="button" onClick={onLogout}><LogOut size={15} /> Log out</button>
          </>
        ) : (
          <button className="login-btn" type="button" onClick={() => onLogin('login')} disabled={busy}>
            {busy ? <Loader2 className="spin" size={15} /> : null}Log in
          </button>
        )}
      </div>
    </header>
  )
}

const GOOGLE_CLIENT_ID = import.meta.env.VITE_GOOGLE_CLIENT_ID || ''

// "Continue with Google". Hidden unless VITE_GOOGLE_CLIENT_ID is set.
function GoogleButton({ onCredential }) {
  const holder = useRef(null)
  const callback = useRef(onCredential)
  useEffect(() => { callback.current = onCredential })

  useEffect(() => {
    if (!GOOGLE_CLIENT_ID || !holder.current) return undefined
    let cancelled = false
    const draw = () => {
      if (cancelled || !window.google?.accounts?.id || !holder.current) return
      window.google.accounts.id.initialize({ client_id: GOOGLE_CLIENT_ID, callback: (response) => callback.current(response.credential) })
      window.google.accounts.id.renderButton(holder.current, { theme: 'filled_black', size: 'large', text: 'continue_with', shape: 'rectangular', width: 320 })
    }
    if (window.google?.accounts?.id) {
      draw()
    } else {
      let script = document.querySelector('script[data-google-gsi]')
      if (!script) {
        script = document.createElement('script')
        script.src = 'https://accounts.google.com/gsi/client'
        script.async = true
        script.dataset.googleGsi = '1'
        document.head.appendChild(script)
      }
      script.addEventListener('load', draw)
    }
    return () => { cancelled = true }
  }, [])

  if (!GOOGLE_CLIENT_ID) return null
  return (
    <div className="auth-google">
      <div className="auth-or"><span>or</span></div>
      <div ref={holder} className="auth-google-btn" />
    </div>
  )
}

function AuthDialog({ mode, busy, error, onClose, onModeChange, onSubmit }) {
  const [identifier, setIdentifier] = useState('')
  const [userId, setUserId] = useState('')
  const [name, setName] = useState('')
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState('')

  const submit = (event) => {
    event.preventDefault()
    if (mode === 'register') {
      onSubmit({ mode, userId: userId.trim(), name: name.trim(), email: email.trim(), password })
      return
    }
    const value = identifier.trim()
    onSubmit({ mode, userId: value.includes('@') ? '' : value, email: value.includes('@') ? value : '', password })
  }

  return (
    <div className="auth-backdrop" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <section className="auth-dialog" role="dialog" aria-modal="true" aria-labelledby="auth-title">
        <div className="auth-dialog-head">
          <div>
            <span className="auth-kicker">Sarvaex account</span>
            <h2 id="auth-title">{mode === 'register' ? 'Create your account' : 'Welcome back'}</h2>
          </div>
          <button className="icon-btn auth-close" type="button" title="Close" aria-label="Close" onClick={onClose}><X size={18} /></button>
        </div>
        <div className="auth-switcher" role="tablist" aria-label="Authentication mode">
          <button className={mode === 'login' ? 'active' : ''} type="button" onClick={() => onModeChange('login')}>Log in</button>
          <button className={mode === 'register' ? 'active' : ''} type="button" onClick={() => onModeChange('register')}>Create account</button>
        </div>
        <form className="auth-form" onSubmit={submit}>
          {mode === 'register' ? (
            <>
              <label>Name<input value={name} onChange={(event) => setName(event.target.value)} placeholder="Your name" autoComplete="name" maxLength={80} /></label>
              <label>User ID<input value={userId} onChange={(event) => setUserId(event.target.value)} placeholder="your-name" autoComplete="username" minLength={3} maxLength={32} required /></label>
              <label>Email<input type="email" value={email} onChange={(event) => setEmail(event.target.value)} placeholder="you@example.com" autoComplete="email" required /></label>
            </>
          ) : (
            <label>Email or user ID<input value={identifier} onChange={(event) => setIdentifier(event.target.value)} placeholder="you@example.com" autoComplete="username" required /></label>
          )}
          <label>Password<input type="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder="At least 10 characters" autoComplete={mode === 'register' ? 'new-password' : 'current-password'} minLength={10} required /></label>
          {error ? <p className="auth-error">{error}</p> : null}
          <button className="auth-submit" type="submit" disabled={busy}>
            {busy ? <Loader2 className="spin" size={16} /> : mode === 'register' ? <UserRound size={16} /> : <LockKeyhole size={16} />}
            {mode === 'register' ? 'Create account' : 'Log in'}
          </button>
        </form>
        <GoogleButton onCredential={(credential) => onSubmit({ mode: 'google', credential })} />
        <p className="auth-footnote">Your password is stored securely and is never shown in the platform.</p>
      </section>
    </div>
  )
}

function TradeConfirmation({ confirmation, onClose }) {
  const filled = confirmation.status === 'Filled'
  const partial = confirmation.status === 'Partial'
  const pending = ['Pending', 'Open', 'Accepted'].includes(confirmation.status)
  const heading = filled ? 'Trade filled' : partial ? 'Partially filled' : pending ? 'Order placed' : 'Order update'
  const [paused, setPaused] = useState(false)

  useEffect(() => {
    if (paused) return undefined
    const timer = setTimeout(onClose, 7000)
    return () => clearTimeout(timer)
  }, [confirmation, paused, onClose])

  return (
    <div className="trade-confirmation-backdrop" role="presentation">
      <section className={`trade-confirmation ${filled ? 'filled' : pending ? 'pending' : 'updated'}`} role="status" aria-live="polite" aria-labelledby="trade-confirmation-title" onMouseEnter={() => setPaused(true)} onMouseLeave={() => setPaused(false)}>
        <div className="trade-confirmation-icon"><CheckCircle2 size={22} /></div>
        <div className="trade-confirmation-content">
          <div className="trade-confirmation-heading">
            <div>
              <span className="trade-confirmation-kicker">Sarvaex order status</span>
              <h2 id="trade-confirmation-title">{heading}</h2>
            </div>
            <button className="icon-btn" type="button" aria-label="Close confirmation" title="Close" onClick={onClose}><X size={17} /></button>
          </div>
          <p className="trade-confirmation-market">{confirmation.direction} <strong>{confirmation.ticker}</strong></p>
          <div className="trade-confirmation-details">
            <span>Status <b>{confirmation.status}</b></span>
            <span>Quantity <b>{confirmation.filledCount > 0 ? `${confirmation.filledCount}/${confirmation.count}` : confirmation.count}</b></span>
            <span>Order type <b>{confirmation.orderType}</b></span>
          </div>
          {pending ? <p className="trade-confirmation-note">This order is resting in the market. We will update this confirmation when it fills.</p> : null}
        </div>
      </section>
    </div>
  )
}

const API_KEY_SCOPES = [
  ['markets:read', 'Market data'],
  ['account:read', 'Account data'],
  ['orders:read', 'Order history'],
  ['fills:read', 'Fill history'],
  ['trading:write', 'Place and cancel trades'],
  ['websocket:read', 'Live updates'],
]

function ProfilePage({ api, account, onLogout }) {
  const [profile, setProfile] = useState(null)
  const [keys, setKeys] = useState([])
  const [keyName, setKeyName] = useState('')
  const [scopes, setScopes] = useState(API_KEY_SCOPES.map(([scope]) => scope))
  const [revealedKey, setRevealedKey] = useState('')
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [copied, setCopied] = useState(false)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const [profileBody, keyBody] = await Promise.all([
        api('/v1/account/profile'),
        api('/v1/account/api-keys'),
      ])
      setProfile(profileBody)
      setKeys(keyBody?.api_keys || [])
      setError('')
    } catch (err) {
      setError(err.message)
    } finally {
      setLoading(false)
    }
  }, [api])

  useEffect(() => {
    load()
  }, [load])

  const createKey = async (event) => {
    event.preventDefault()
    if (!keyName.trim() || !scopes.length) return
    setBusy(true)
    setError('')
    setRevealedKey('')
    try {
      const body = await api('/v1/account/api-keys', {
        method: 'POST',
        body: JSON.stringify({ name: keyName.trim(), scopes }),
      })
      setKeyName('')
      setRevealedKey(body.key || '')
      await load()
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  const revokeKey = async (keyId) => {
    setBusy(true)
    setError('')
    try {
      await api(`/v1/account/api-keys/${keyId}`, { method: 'DELETE' })
      await load()
    } catch (err) {
      setError(err.message)
    } finally {
      setBusy(false)
    }
  }

  const toggleScope = (scope) => {
    setScopes((current) => current.includes(scope) ? current.filter((item) => item !== scope) : [...current, scope])
  }

  const copyKey = async () => {
    if (!revealedKey || !navigator.clipboard) return
    await navigator.clipboard.writeText(revealedKey)
    setCopied(true)
    window.setTimeout(() => setCopied(false), 1600)
  }

  const name = profile?.name || account.name || account.userId
  const userId = profile?.user_id || account.userId
  const email = profile?.email || account.email

  return (
    <main className="profile-page">
      <div className="profile-heading">
        <div><span className="profile-kicker">Account settings</span><h1>Profile</h1><p>Manage your identity and API access.</p></div>
        <button className="logout-btn" type="button" onClick={onLogout}><LogOut size={15} /> Log out</button>
      </div>
      {error ? <div className="profile-error">{error}</div> : null}
      <section className="profile-grid">
        <article className="profile-card identity-card">
          <div className="profile-card-head"><div><span className="profile-card-kicker">Identity</span><h2>Account details</h2></div><span className="status-pill">{profile?.status || 'ACTIVE'}</span></div>
          <div className="identity-avatar"><UserRound size={24} /></div>
          <div className="profile-fields">
            <div><span>Name</span><strong>{loading ? 'Loading...' : name || '--'}</strong></div>
            <div><span>User ID</span><strong>{loading ? 'Loading...' : userId || '--'}</strong></div>
            <div><span>Email</span><strong><Mail size={14} /> {loading ? 'Loading...' : email || '--'}</strong></div>
            <div><span>Password</span><strong><LockKeyhole size={14} /> ••••••••••</strong><small>Password is securely stored and never displayed.</small></div>
            <div><span>Created</span><strong>{formatProfileDate(profile?.created_at)}</strong></div>
          </div>
        </article>

        <article className="profile-card api-card">
          <div className="profile-card-head"><div><span className="profile-card-kicker">Developer access</span><h2>API keys</h2></div><KeyRound size={20} /></div>
          <p className="profile-description">Create scoped keys for bots and integrations. The secret is shown only once.</p>
          <form className="api-key-form" onSubmit={createKey}>
            <label>Key name<input value={keyName} onChange={(event) => setKeyName(event.target.value)} placeholder="production-bot" maxLength={80} required /></label>
            <div className="scope-picker"><span>Permissions</span><div>{API_KEY_SCOPES.map(([scope, label]) => <label className="scope-option" key={scope}><input type="checkbox" checked={scopes.includes(scope)} onChange={() => toggleScope(scope)} /><span>{label}</span></label>)}</div></div>
            <button className="auth-submit api-create" type="submit" disabled={busy || !scopes.length}><Plus size={16} /> Create API key</button>
          </form>
          {revealedKey ? <div className="key-reveal"><div><span>Copy your new API key</span><strong>{revealedKey}</strong><small>This secret is shown once and cannot be recovered later.</small></div><button type="button" onClick={copyKey}><Copy size={14} /> {copied ? 'Copied' : 'Copy key'}</button></div> : null}
          <div className="api-key-list">
            {keys.length ? keys.map((key) => <div className="api-key-row" key={key.key_id}><div className="api-key-icon"><KeyRound size={15} /></div><div className="api-key-meta"><strong>{key.name}</strong><span>{key.key_prefix} · {(key.scopes || []).join(', ')}</span></div><div className="api-key-date">{key.revoked_at ? 'Revoked' : key.expires_at ? `Expires ${formatProfileDate(key.expires_at)}` : 'Active'}</div><button className="icon-btn api-revoke" type="button" title={`Revoke ${key.name}`} aria-label={`Revoke ${key.name}`} disabled={busy || Boolean(key.revoked_at)} onClick={() => revokeKey(key.key_id)}><Trash2 size={15} /></button></div>) : <div className="api-empty">No API keys yet.</div>}
          </div>
        </article>
      </section>
    </main>
  )
}

function formatProfileDate(value) {
  if (!value) return '--'
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? '--' : date.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' })
}

function HealthPage({ api }) {
  const [health, setHealth] = useState(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')

  const loadHealth = useCallback(async () => {
    try {
      const body = await api('/v1/health/overview')
      setHealth(body)
      setError('')
    } catch (err) {
      setError(err.message)
    } finally {
      setLoading(false)
    }
  }, [api])

  useEffect(() => {
    loadHealth()
    const interval = setInterval(loadHealth, 2500)
    return () => clearInterval(interval)
  }, [loadHealth])

  const items = health?.items || []
  const summary = health?.summary || {}

  return (
    <main className="health-page">
      <section className="health-hero">
        <div>
          <p className="portfolio-kicker">Sarvaex system status</p>
          <h1>Health</h1>
        </div>
        <button className="secondary-btn refresh-btn" type="button" onClick={loadHealth}><RefreshCw size={16} /> Refresh</button>
      </section>

      <section className="health-summary">
        <div>
          <span>Running</span>
          <strong>{summary.running ?? 0}</strong>
        </div>
        <div>
          <span>Not running</span>
          <strong className={summary.not_running ? 'pnl-negative' : 'pnl-flat'}>{summary.not_running ?? 0}</strong>
        </div>
        <div>
          <span>Total checks</span>
          <strong>{summary.total ?? items.length}</strong>
        </div>
      </section>

      <section className="health-panel">
        <div className="panel-head">
          <h2>Backend and simulators</h2>
          <span>{health?.generated_at ? `Updated ${formatTime(health.generated_at)}` : 'Waiting for status'}</span>
        </div>
        {error ? <div className="notice error health-error">{error}</div> : null}
        {loading ? (
          <div className="loading-panel"><Loader2 className="spin" /> Loading health checks...</div>
        ) : (
          <div className="health-table">
            <div className="health-row health-header"><span>Service</span><span>Type</span><span>Status</span><span>Latency</span><span>Error / detail</span></div>
            {items.map((item) => (
              <div className="health-row" key={`${item.kind}-${item.name}`}>
                <span>{item.name}</span>
                <span>{item.kind}</span>
                <span className={item.status === 'running' ? 'health-status running' : 'health-status down'}>
                  <i /> {item.status === 'running' ? 'Running' : 'Not running'}
                </span>
                <span>{Number.isFinite(Number(item.latency_ms)) ? `${item.latency_ms} ms` : '--'}</span>
                <span title={item.target || ''}>{item.message || '--'}</span>
              </div>
            ))}
          </div>
        )}
      </section>
    </main>
  )
}

function buildTrendingSections(markets, fills) {
  const fillCounts = fills.reduce((counts, fill) => {
    if (fill?.ticker) counts[fill.ticker] = (counts[fill.ticker] || 0) + 1
    return counts
  }, {})
  const groups = new Map()
  markets.forEach((market, index) => {
    const section = contractSection(market)
    const priority = String(market.launch_priority || market.launchPriority || '').toUpperCase()
    const priorityScore = priority.startsWith('P1') ? 3 : priority.startsWith('P2') ? 2 : priority.startsWith('P3') ? 1 : 0
    const score = (market.catalogOnly ? 0 : 1000) + (fillCounts[market.ticker] || 0) * 10 + priorityScore
    const items = groups.get(section) || []
    items.push({ market, score, index })
    groups.set(section, items)
  })

  const knownSections = MARKET_SECTIONS.slice(1)
  const sections = [...knownSections, ...[...groups.keys()].filter((section) => !knownSections.includes(section))]
  return sections
    .map((section) => ({
      section,
      markets: (groups.get(section) || [])
        .sort((a, b) => b.score - a.score || a.index - b.index)
        .slice(0, 4)
        .map(({ market }) => market),
    }))
    .filter((group) => group.markets.length)
}

function buildTrendingMarkets(markets, fills) {
  return buildTrendingSections(markets, fills).flatMap((group) => group.markets)
}

const BOARD_ROWS = 8

function boardClock() {
  return new Date().toLocaleTimeString('en-GB', { hour12: false, timeZone: 'America/New_York' })
}

function DepartureBoard({ markets, fills, marketPrices, onSelect }) {
  const [clock, setClock] = useState(boardClock)
  const [offset, setOffset] = useState(0)
  const live = useMemo(() => markets
    .filter((market) => !market.catalogOnly && new Date(market.close_at || market.closeAt || market.expected_resolution_at) > new Date())
    .sort((a, b) => new Date(a.close_at || a.closeAt || a.expected_resolution_at) - new Date(b.close_at || b.closeAt || b.expected_resolution_at)), [markets])
  useEffect(() => {
    const tick = setInterval(() => setClock(boardClock()), 1000)
    return () => clearInterval(tick)
  }, [])
  useEffect(() => {
    if (live.length <= BOARD_ROWS) return undefined
    const flip = setInterval(() => setOffset((value) => (value + 1) % live.length), 6000)
    return () => clearInterval(flip)
  }, [live.length])
  const rows = Array.from({ length: Math.min(BOARD_ROWS, live.length) }, (_, index) => live[(offset + index) % live.length])
  return (
    <div className="dep-board">
      <div className="dep-head">
        <span className="dep-tag">Board</span>
        <small>Sorted by settle date · {live.length} live</small>
        <small className="dep-clock">Board time <b>{clock} ET</b><i /></small>
      </div>
      <div className="dep-cols"><span>Settles</span><span /><span>Market</span><span>Status</span><span>Trade</span></div>
      <div className="dep-rows">
        {rows.map((market, index) => {
          const price = Math.max(1, Math.min(99, Math.round(marketPrices[market.ticker] || impliedPrice(market, fills))))
          const closeAt = new Date(market.close_at || market.closeAt || market.expected_resolution_at)
          const closing = closeAt - Date.now() < 3 * 24 * 3600 * 1000
          return (
            <button type="button" className="dep-row" key={market.ticker} onClick={() => onSelect(market.ticker)} style={{ animationDelay: `${index * 40}ms` }}>
              <span>{closeAt.toLocaleDateString('en-US', { month: 'short', day: '2-digit', timeZone: 'UTC' }).toUpperCase()}</span>
              <span><img src={`/SarvaeX_contract_logos/logos/${encodeURIComponent(market.ticker)}.svg`} alt="" onError={(event) => { event.currentTarget.style.visibility = 'hidden' }} /></span>
              <span className="dep-title">{cardMarketTitle(market)}</span>
              <span className={closing ? 'dep-status closing' : 'dep-status'}><i />{closing ? 'Closing' : 'Live'}</span>
              <span className="dep-trade"><em className="yes">YES {price}¢</em><em className="no">NO {100 - price}¢</em></span>
            </button>
          )
        })}
      </div>
      <div className="dep-foot"><span className="live">Live</span><span className="closing">Closing</span><button type="button" onClick={() => window.location.assign('/terminal')}>Open terminal →</button></div>
    </div>
  )
}


const REQUEST_CATEGORIES = [['Economics', 'Econ'], ['Finance', 'Finance'], ['Crypto', 'Crypto'], ['Commodities', 'Commod'], ['Climate', 'Climate'], ['Geopolitics / Shipping', 'Geo']]
const REQUEST_STATUS = { REQUESTED: 'Requested', UNDER_REVIEW: 'Under review', IN_VOTE: 'In a vote', LISTED: 'Listed', DECLINED: 'Declined' }

function RequestForm({ api, authed, onLogin, onCreated }) {
  const [question, setQuestion] = useState('')
  const [kind, setKind] = useState('BINARY')
  const [category, setCategory] = useState('Economics')
  const [source, setSource] = useState('')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState({ tone: '', text: '' })

  const submit = async (event) => {
    event.preventDefault()
    if (!authed) { onLogin('login'); return }
    const text = question.trim()
    if (text.length < 10) { setMessage({ tone: 'error', text: 'Write the question in at least 10 characters.' }); return }
    setBusy(true)
    setMessage({ tone: '', text: '' })
    try {
      const created = await api('/v1/market-requests', { method: 'POST', body: JSON.stringify({ question: text, kind, category, source: source.trim() || null }) })
      setQuestion('')
      setSource('')
      track('market_request_submit', { kind, category })
      setMessage({ tone: 'ok', text: `Request ${created.ref} received.` })
      onCreated?.(created)
    } catch (error) {
      setMessage({ tone: 'error', text: error.message })
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="req-form" onSubmit={submit}>
      <label htmlFor="req-question">What do you want to trade?</label>
      <div className="req-input"><span>REQ</span><span>&gt;</span>
        <input id="req-question" type="text" maxLength={300} value={question} onChange={(event) => setQuestion(event.target.value)} placeholder="e.g. Will Brent settle above $90?" />
      </div>
      <div className="req-chips"><span>Type</span>
        <button type="button" aria-pressed={kind === 'BINARY'} onClick={() => setKind('BINARY')}>Yes/No</button>
        <button type="button" aria-pressed={kind === 'FUTURE'} onClick={() => setKind('FUTURE')}>Future</button>
      </div>
      <div className="req-chips"><span>On</span>
        {REQUEST_CATEGORIES.map(([value, label]) => <button type="button" key={value} aria-pressed={category === value} onClick={() => setCategory(value)}>{label}</button>)}
      </div>
      <div className="req-input small"><span>SRC</span>
        <input type="text" maxLength={200} value={source} onChange={(event) => setSource(event.target.value)} placeholder="Source (optional), e.g. ICE Brent settlement" />
      </div>
      <div className="req-actions">
        <button type="submit" className="req-submit" disabled={busy || (authed && !question.trim())}>{authed ? (busy ? 'Sending…' : 'Submit request') : 'Log in to request'}</button>
        {message.text ? <small className={`req-msg ${message.tone}`}>{message.text}</small> : <small>We name the source before it lists</small>}
      </div>
    </form>
  )
}

function RequestPanel({ api, authed, onLogin, onSelect, onOpenRequests }) {
  const [requests, setRequests] = useState([])

  useEffect(() => {
    if (!authed) {
      setRequests([])
      return undefined
    }
    let cancelled = false
    api('/v1/market-requests')
      .then((body) => { if (!cancelled) setRequests(body?.requests || []) })
      .catch(() => {})
    return () => { cancelled = true }
  }, [api, authed])

  return (
    <aside className="live-panel request-panel" aria-label="Request a market">
      <div className="live-panel-head req-head"><span><b className="req-code">REQ</b> Request a market</span><span>{authed ? `${requests.length} requested` : ''}</span></div>
      <RequestForm api={api} authed={authed} onLogin={onLogin} onCreated={(created) => setRequests((current) => [created, ...current])} />
      <div className="req-list-head"><span>Your latest requests</span></div>
      <div className="req-list">
        {!authed ? <p className="req-empty">Log in to see your requests.</p> : requests.length === 0 ? <p className="req-empty">You haven't requested any markets yet.</p> : requests.slice(0, 2).map((item) => (
          <div className="req-item" key={item.request_id}>
            <span className="req-q">{item.question}</span>
            <span className="req-meta">
              <em>{item.kind === 'FUTURE' ? 'Future' : 'Yes/No'}</em>
              <span>{item.category}</span>
              <span className={`req-status ${item.status.toLowerCase()}`}><i />{REQUEST_STATUS[item.status] || item.status}</span>
            </span>
            {item.status === 'LISTED' && item.listed_ticker ? <button type="button" className="req-link" onClick={() => onSelect(item.listed_ticker)}>Trade {item.listed_ticker} →</button> : null}
            {item.status === 'DECLINED' && item.decline_reason ? <small className="req-reason">{item.decline_reason}</small> : null}
          </div>
        ))}
      </div>
      <button type="button" className="live-all" onClick={onOpenRequests}>All requests <span>→</span></button>
    </aside>
  )
}

const REQUEST_PAGE_SIZE = 8

function requestDate(value) {
  return new Date(value).toLocaleDateString('en-US', { month: 'short', day: 'numeric' })
}

function RequestsPage({ api, authed, onLogin, onSelect, onBack, onOpenVotes }) {
  const [rows, setRows] = useState([])
  const [loading, setLoading] = useState(true)
  const [status, setStatus] = useState('ALL')
  const [kind, setKind] = useState('')
  const [category, setCategory] = useState('')
  const [sort, setSort] = useState('newest')
  const [page, setPage] = useState(0)

  const load = useCallback(() => {
    if (!authed) { setRows([]); setLoading(false); return Promise.resolve() }
    return api('/v1/market-requests')
      .then((body) => setRows((body?.requests || []).map((row) => ({ ...row, mine: true }))))
      .catch(() => setRows([]))
      .finally(() => setLoading(false))
  }, [api, authed])
  useEffect(() => { load() }, [load])
  useEffect(() => { setPage(0) }, [status, kind, category, sort])

  const count = (predicate) => rows.filter(predicate).length
  const open = (row) => row.status === 'REQUESTED' || row.status === 'UNDER_REVIEW' || row.status === 'IN_VOTE'
  const filtered = rows
    .filter((row) => (status === 'ALL' ? true : status === 'OPEN' ? open(row) : row.status === status))
    .filter((row) => !kind || row.kind === kind)
    .filter((row) => !category || row.category === category)
    .sort((a, b) => (sort === 'oldest' ? new Date(a.created_at) - new Date(b.created_at) : new Date(b.created_at) - new Date(a.created_at)))
  const pages = Math.max(1, Math.ceil(filtered.length / REQUEST_PAGE_SIZE))
  const visible = filtered.slice(page * REQUEST_PAGE_SIZE, (page + 1) * REQUEST_PAGE_SIZE)
  const listed = rows.filter((row) => row.status === 'LISTED' && row.listed_ticker).slice(0, 4)
  const FilterBtn = ({ active, onClick, children, n }) => (
    <button type="button" className={active ? 'rq-filter active' : 'rq-filter'} onClick={onClick}>{children}{n !== undefined ? <small>{n}</small> : null}</button>
  )

  return (
    <main className="dashboard-page requests-page">
      <header className="rq-head">
        <button type="button" className="rq-back" onClick={onBack}>← Discover</button>
        <h1>Your market requests</h1>
        <small>{rows.length} requests · {count(open)} open · {count((row) => row.status === 'UNDER_REVIEW')} under review · {count((row) => row.status === 'IN_VOTE')} in a vote · {count((row) => row.status === 'LISTED')} listed</small>
      </header>
      <div className="rq-layout">
        <aside className="rq-side">
          <h4>Status</h4>
          <FilterBtn active={status === 'ALL'} onClick={() => setStatus('ALL')} n={rows.length}>All requests</FilterBtn>
          <FilterBtn active={status === 'OPEN'} onClick={() => setStatus('OPEN')} n={count(open)}>Open</FilterBtn>
          {['REQUESTED', 'UNDER_REVIEW', 'IN_VOTE', 'LISTED', 'DECLINED'].map((value) => (
            <FilterBtn key={value} active={status === value} onClick={() => setStatus(value)} n={count((row) => row.status === value)}>{REQUEST_STATUS[value]}</FilterBtn>
          ))}
          <h4>Type</h4>
          <FilterBtn active={kind === 'BINARY'} onClick={() => setKind(kind === 'BINARY' ? '' : 'BINARY')} n={count((row) => row.kind === 'BINARY')}>Yes/No</FilterBtn>
          <FilterBtn active={kind === 'FUTURE'} onClick={() => setKind(kind === 'FUTURE' ? '' : 'FUTURE')} n={count((row) => row.kind === 'FUTURE')}>Futures</FilterBtn>
          <h4>Category</h4>
          {REQUEST_CATEGORIES.map(([value]) => (
            <FilterBtn key={value} active={category === value} onClick={() => setCategory(category === value ? '' : value)} n={count((row) => row.category === value)}>{value}</FilterBtn>
          ))}
        </aside>
        <section className="rq-main">
          <div className="rq-form-box">
            <RequestForm api={api} authed={authed} onLogin={onLogin} onCreated={load} />
          </div>
          <div className="rq-table">
            <div className="rq-table-head">
              <span>{filtered.length} {status === 'ALL' ? '' : status === 'OPEN' ? 'open ' : `${REQUEST_STATUS[status].toLowerCase()} `}requests</span>
              <span className="rq-sort">
                <button type="button" className={sort === 'newest' ? 'active' : ''} onClick={() => setSort('newest')}>Newest</button>
                <button type="button" className={sort === 'oldest' ? 'active' : ''} onClick={() => setSort('oldest')}>Oldest</button>
              </span>
            </div>
            <div className="rq-row rq-cols"><span>Ref</span><span>Request</span><span>Category</span><span>Requested</span><span>Status</span><span>Action</span></div>
            {!authed ? <p className="req-empty">Log in to see your requests.</p> : loading ? <p className="req-empty">Loading requests…</p> : visible.length === 0 ? <p className="req-empty">{rows.length === 0 ? "You haven't requested any markets yet." : 'No requests match these filters.'}</p> : visible.map((row) => (
              <div className={row.status === 'DECLINED' ? 'rq-row declined' : 'rq-row'} key={row.request_id}>
                <span className="rq-ref">{row.ref}</span>
                <span className="rq-req">
                  <b>{row.question}</b>
                  <em>{row.kind === 'FUTURE' ? 'Future' : 'Yes/No'}</em>
                  <small>{row.status === 'DECLINED' && row.decline_reason ? `Declined: ${row.decline_reason}` : row.source ? `Suggested source: ${row.source}` : ''}{row.status === 'LISTED' && row.listed_ticker ? ` Listed as ${row.listed_ticker}` : ''}</small>
                </span>
                <span>{row.category}</span>
                <span>{requestDate(row.created_at)}</span>
                <span className={`req-status ${row.status.toLowerCase()}`}><i />{REQUEST_STATUS[row.status] || row.status}</span>
                <span className="rq-action">
                  {row.status === 'LISTED' && row.listed_ticker ? <button type="button" onClick={() => onSelect(row.listed_ticker)}>Trade →</button> : null}
                  {row.status === 'IN_VOTE' && onOpenVotes ? <button type="button" onClick={onOpenVotes}>See the vote →</button> : null}
                </span>
              </div>
            ))}
            <div className="rq-table-foot">
              <span>Showing {visible.length} of {filtered.length}</span>
              <span>
                <button type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>‹ Prev</button>
                <button type="button" disabled={page >= pages - 1} onClick={() => setPage(page + 1)}>Next ›</button>
              </span>
            </div>
          </div>
        </section>
        <aside className="rq-right">
          <div className="rq-box">
            <h4>How: from request to listing</h4>
            <ol>
              <li><b>You request</b><span>One question, a date, and ideally the source you'd settle it on.</span></li>
              <li><b>We review it</b><span>The listings desk checks demand, a settleable source and category fit, then fixes the publication, rule and close time, or declines and says why.</span></li>
              <li><b>It lists</b><span>The market appears on the board; the status here changes to Listed.</span></li>
            </ol>
          </div>
          <div className="rq-box">
            <h4>Your listed markets</h4>
            {listed.length === 0 ? <p className="req-empty">Nothing listed from requests yet.</p> : listed.map((row) => (
              <button type="button" className="rq-listed" key={row.request_id} onClick={() => onSelect(row.listed_ticker)}>{row.listed_ticker}</button>
            ))}
          </div>
          <div className="rq-box rq-stats">
            <span><small>Requests</small><b>{rows.length}</b></span>
            <span><small>Open</small><b>{count(open)}</b></span>
            <span><small>Listed</small><b>{count((row) => row.status === 'LISTED')}</b></span>
          </div>
        </aside>
      </div>
    </main>
  )
}

const MARKET_VIEW_KEY = 'sarvaex.markets.view'

// Cards or list for the market pages; remembered between visits.
function useMarketView() {
  const [view, setView] = useState(() => {
    try { return localStorage.getItem(MARKET_VIEW_KEY) === 'list' ? 'list' : 'card' } catch { return 'card' }
  })
  const choose = useCallback((next) => {
    setView(next)
    try { localStorage.setItem(MARKET_VIEW_KEY, next) } catch { /* private mode */ }
  }, [])
  return [view, choose]
}

function ViewToggle({ view, onChange }) {
  return (
    <div className="view-bar">
      <div className="view-toggle" role="group" aria-label="Market layout">
        <button type="button" className={view === 'card' ? 'active' : ''} aria-pressed={view === 'card'} onClick={() => onChange('card')}><LayoutGrid size={14} /> Cards</button>
        <button type="button" className={view === 'list' ? 'active' : ''} aria-pressed={view === 'list'} onClick={() => onChange('list')}><ListIcon size={14} /> List</button>
      </div>
    </div>
  )
}

// One set of markets as cards or as list rows (same click target either way).
function MarketCollection({ view, markets, fills, marketPrices, section, onSelect, kind = 'binary', gridClass = 'market-grid' }) {
  const CardForKind = kind === 'future' ? FutureCard : MarketCard
  if (view !== 'list') {
    return (
      <div className={gridClass}>
        {markets.map((market, index) => (
          <CardForKind key={market.ticker} market={market} fills={fills} marketPrices={marketPrices} index={index} section={section} onClick={() => onSelect(market.ticker)} />
        ))}
      </div>
    )
  }
  if (kind === 'future') {
    return (
      <div className="sml market-list">
        <div className="sml-head" aria-hidden="true"><span>Future</span><span>Last price</span><span /><span>Range</span><span>Settles</span></div>
        {markets.map((market) => <FutureRow key={market.ticker} market={market} fills={fills} marketPrices={marketPrices} onClick={() => onSelect(market.ticker)} />)}
      </div>
    )
  }
  return (
    <div className="bml market-list">
      <div className="bml-head" aria-hidden="true"><span>Market</span><span>Chance</span><span /><span>Buy</span><span>Settles</span></div>
      {markets.map((market) => <BinaryRow key={market.ticker} market={market} fills={fills} marketPrices={marketPrices} onClick={() => onSelect(market.ticker)} />)}
    </div>
  )
}

function BinaryRow({ market, fills, marketPrices, onClick }) {
  const price = Math.max(1, Math.min(99, Math.round(Number(marketPrices[market.ticker] || impliedPrice(market, fills)))))
  const view = binaryView({ yes: price, change: 0, settle: marketSettlement(market), traded: !market.catalogOnly })
  const title = cardMarketTitle(market)
  return (
    <div className="bml-row" role="button" tabIndex="0" onClick={onClick} onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onClick() } }}>
      <span className="bml-q" title={title}>{title}</span>
      <div className="bml-odds">
        {view.traded
          ? <><b>{view.odds}</b><div className="bm-bar" aria-hidden="true"><i style={{ width: `${view.width}%` }} /></div></>
          : <span className="bm-lbl">No trades yet</span>}
      </div>
      <span className="bm-chg flat" />
      <div className="bml-btns">
        <button type="button" className="bm-btn yes" onClick={(event) => { event.stopPropagation(); onClick() }}>Yes<span>{price}¢</span></button>
        <button type="button" className="bm-btn no" onClick={(event) => { event.stopPropagation(); onClick() }}>No<span>{100 - price}¢</span></button>
      </div>
      <span className={`bml-exp${view.st.soon ? ' bm-soon' : ''}`}>{view.st.text}</span>
    </div>
  )
}

function FutureRow({ market, fills, marketPrices, onClick }) {
  const price = marketPrices[market.ticker] || impliedPrice(market, fills)
  const min = Number(market.min_price_ticks ?? market.minPriceTicks ?? 0)
  const max = Number(market.max_price_ticks ?? market.maxPriceTicks ?? Math.max(price, 1))
  const pos = max > min ? Math.max(0, Math.min(100, ((price - min) / (max - min)) * 100)) : 50
  const closes = epochSeconds(market.close_at || market.closeAt || market.expected_resolution_at)
  const st = closes ? settleText(new Date(closes * 1000).toISOString()) : { text: 'Open', soon: false }
  return (
    <div className="sml-row" role="button" tabIndex="0" onClick={onClick} onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onClick() } }}>
      <div className="sml-name"><b>{cardMarketTitle(market)}</b><small>{market.ticker}</small></div>
      <div className="sml-val">{formatFuturePrice(market, price)}</div>
      <div className="sml-chg" />
      <div className="sml-range"><span>{formatFuturePrice(market, min)}</span><div className="sml-bar"><u style={{ width: `${pos}%` }} /><i style={{ left: `${pos}%` }} /></div><span>{formatFuturePrice(market, max)}</span></div>
      <div className={`sml-exp${st.soon ? ' soon' : ''}`}>{st.text}</div>
    </div>
  )
}

function MarketDashboard({ loading, markets, fills, marketPrices, onSelect, searchQuery, api, authed, onLogin, onOpenRequests }) {
  const getPublic = useCallback((path) => api(path, { auth: false }), [api])
  const [section, setSection] = useState('Trending')
  const [view, setView] = useMarketView()
  const onOpenSection = setSection
  const filteredMarkets = markets.filter((market) => marketMatchesSearch(market, searchQuery))
  const rows = section === 'Trending'
    ? buildTrendingMarkets(filteredMarkets, fills)
    : filteredMarkets.filter((market) => contractSection(market) === section)
  return (
    <main className="dashboard-page">
      <style>{BINARY_CSS}</style>
      <nav className="category-nav" aria-label="Market categories">
        {MARKET_SECTIONS.map((item) => <button className={section === item ? 'category-link active' : 'category-link'} type="button" key={item} onClick={() => setSection(item)}>{item}</button>)}
      </nav>
      <ViewToggle view={view} onChange={setView} />
      {section === 'Trending' ? (
        <>
          <section className="dashboard-hero">
            <DepartureBoard markets={markets} fills={fills} marketPrices={marketPrices} onSelect={onSelect} />
            <RequestPanel api={api} authed={authed} onLogin={onLogin} onSelect={onSelect} onOpenRequests={onOpenRequests} />
          </section>
        </>
      ) : null}

      {loading ? (
        <div className="loading-panel"><Loader2 className="spin" /> Loading Sarvaex markets...</div>
      ) : rows.length ? (
        section === 'Trending' ? (
          buildTrendingSections(filteredMarkets, fills).map((group) => (
            <section className="trending-section" key={group.section} aria-label={group.section}>
              <div className="trending-section-head">
                <h2 className="trending-section-title"><button type="button" onClick={() => onOpenSection(group.section)}>{group.section}<ChevronRight size={22} aria-hidden="true" /></button></h2>
                <small className="section-count">{group.markets.length} markets</small>
                <button type="button" className="view-all" onClick={() => onOpenSection(group.section)}>View all →</button>
              </div>
              <MarketCollection view={view} markets={group.markets} fills={fills} marketPrices={marketPrices} section={section} onSelect={onSelect} />
            </section>
          ))
        ) : (
          <SectionView key={section} section={section} markets={rows} fills={fills} marketPrices={marketPrices} onSelect={onSelect} getPublic={getPublic} view={view} />
        )
      ) : <div className="loading-panel">No markets match your search.</div>}
      <footer className="status-bar"><span><i /> Connected</span><span>{markets.filter((m) => !m.catalogOnly).length} live</span></footer>
    </main>
  )
}

function FeaturedFutureCard({ market, fills, marketPrices, onOpen, nav }) {
  const price = Number(marketPrices[market.ticker] || impliedPrice(market, fills))
  const min = Number(market.min_price_ticks ?? market.minPriceTicks ?? 0)
  const max = Number(market.max_price_ticks ?? market.maxPriceTicks ?? Math.max(price, 1))
  const marketFills = fills.filter((fill) => fill.ticker === market.ticker)
  const settlementSource = market.settlement_source || market.settlementSource || 'Not published'
  return (
    <article className="featured-market-card">
      <div className="featured-market-head">
        <span className="featured-category"><img className="featured-logo-sm" src={`/SarvaeX_contract_logos/logos/${encodeURIComponent(market.ticker)}.svg`} alt="" onError={(event) => { event.currentTarget.style.display = 'none' }} />{binaryCardCategory(market)}</span>
        <span className="featured-head-right">
          {formatDate(market.close_at || market.closeAt || market.expected_resolution_at)}
          {nav}
        </span>
      </div>
      <div className="featured-market-body">
        <div className="featured-market-copy">
          <span className="featured-kicker">Featured future</span>
          <button className="featured-title" type="button" onClick={onOpen}>{cardMarketTitle(market)}</button>
          <p className="featured-settlement"><span>Settlement source</span>{settlementSource.split(/\s*SarvaeX oracle/)[0]}</p>
          <div className="featured-price"><strong>{formatFuturePrice(market, price)}</strong><span>last price</span></div>
          <p>Range {formatFuturePrice(market, min)} – {formatFuturePrice(market, max)}</p>
          <div className="featured-outcomes">
            <button type="button" className="featured-outcome yes" onClick={onOpen}><span>Long</span></button>
            <button type="button" className="featured-outcome no" onClick={onOpen}><span>Short</span></button>
          </div>
        </div>
        <div className="featured-market-chart featured-future-chart">
          <KlineFutureChart fills={marketFills} market={market} period="1h" />
        </div>
      </div>
      <div className="featured-market-foot">
        <span>{marketFills.length ? `${marketFills.length} recent fills` : 'Live market'}</span>
        <button type="button" onClick={onOpen}>Open market <ArrowLeft size={13} className="featured-open-icon" /></button>
      </div>
    </article>
  )
}

function FeaturedMarketCard({ market, markets, fills, marketPrices, getPublic, onOpen, nav }) {
  const price = Math.max(1, Math.min(99, Number(marketPrices[market.ticker] || impliedPrice(market, fills))))
  const yesAsk = Math.round(price)
  const noAsk = 100 - yesAsk
  const settlementSource = market.settlement_source || market.settlementSource || 'Not published'
  const marketFills = fills.filter((fill) => fill.ticker === market.ticker)
  return (
    <article className="featured-market-card">
      <div className="featured-market-head">
        <span className="featured-category"><img className="bmc-logo" src={`/SarvaeX_contract_logos/logos/${encodeURIComponent(market.ticker)}.svg`} alt="" onError={(event) => { event.currentTarget.style.display = 'none' }} />{binaryCardCategory(market)}</span>
        <span className="featured-head-right">
          {formatDate(market.close_at || market.closeAt || market.expected_resolution_at)}
          {nav}
        </span>
      </div>
      <div className="featured-market-body">
        <div className="featured-market-copy">
          <span className="featured-kicker">Featured market</span>
          <button className="featured-title" type="button" onClick={onOpen}>{cardMarketTitle(market)}</button>
          <p className="featured-settlement"><span>Settlement source</span>{settlementSource}</p>
          <div className="featured-price"><strong>{yesAsk}%</strong><span>implied probability</span></div>
          <div className="featured-outcomes">
            <button type="button" className="featured-outcome yes" onClick={onOpen}><span>Yes</span><b>{yesAsk}c</b></button>
            <button type="button" className="featured-outcome no" onClick={onOpen}><span>No</span><b>{noAsk}c</b></button>
          </div>
        </div>
        <div className="featured-market-chart">
          <ProbabilityChart key={market.ticker} market={market} markets={markets} prices={marketPrices} getPublic={getPublic} />
        </div>
      </div>
      <div className="featured-market-foot">
        <span>{marketFills.length ? `${marketFills.length} recent fills` : 'Live market'}</span>
        <button type="button" onClick={onOpen}>Open market <ArrowLeft size={13} className="featured-open-icon" /></button>
      </div>
    </article>
  )
}

const SECTION_SORTS = ['Trending', 'Closing soon']

function marketTopic(market) {
  return String(workbookMetadata(market).subcategory || '').split(/\s+[–-]\s+/)[0].trim()
}

function sortSectionMarkets(markets, fills, sort) {
  const fillCounts = fills.reduce((counts, fill) => {
    if (fill?.ticker) counts[fill.ticker] = (counts[fill.ticker] || 0) + 1
    return counts
  }, {})
  const closeAt = (market) => new Date(market.close_at || market.closeAt || market.expected_resolution_at || 0).getTime() || Infinity
  const score = (market) => (market.catalogOnly ? 0 : 1000) + (fillCounts[market.ticker] || 0) * 10
  return [...markets].sort((a, b) => (sort === 'Closing soon' ? closeAt(a) - closeAt(b) : score(b) - score(a)))
}

function SectionView({ section, markets, fills, marketPrices, onSelect, kind = 'binary', getPublic, view = 'card' }) {
  const [filter, setFilter] = useState('')
  const [sort, setSort] = useState('Trending')
  const [featuredIndex, setFeaturedIndex] = useState(0)
  const countBy = (keyOf) => {
    const counts = new Map()
    markets.forEach((market) => { const key = keyOf(market); if (key) counts.set(key, (counts.get(key) || 0) + 1) })
    return [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
  }
  const topics = countBy(marketTopic)
  const regions = countBy((market) => workbookMetadata(market).region)
  const visible = markets.filter((market) => {
    if (!filter) return true
    const [type, value] = [filter.slice(0, filter.indexOf(':')), filter.slice(filter.indexOf(':') + 1)]
    return (type === 'topic' ? marketTopic(market) : workbookMetadata(market).region) === value
  })
  const sorted = sortSectionMarkets(markets, fills, sort)
  const featured = sorted.slice(0, 3)
  const current = featured[featuredIndex % Math.max(featured.length, 1)]
  const rest = filter ? sortSectionMarkets(visible, fills, sort) : sorted.slice(featured.length)
  const pick = setFilter
  const FeaturedCard = kind === 'future' ? FeaturedFutureCard : FeaturedMarketCard
  const filterButton = (key, label, count) => (
    <button type="button" key={key} className={filter === key ? 'section-filter active' : 'section-filter'} onClick={() => pick(key)}>{label}{count ? <small>{count}</small> : null}</button>
  )
  return (
    <div className="section-layout">
      <aside className="section-filters" aria-label={`${section} filters`}>
        {filterButton('', 'All markets', markets.length)}
        {topics.length > 0 && <h4>Topics</h4>}
        {topics.map(([topic, count]) => filterButton(`topic:${topic}`, topic, count))}
        {regions.length > 1 && <h4>Regions</h4>}
        {regions.length > 1 && regions.map(([region, count]) => filterButton(`region:${region}`, region, count))}
      </aside>
      <div className="section-main">
        <div className="section-head">
          <h2><i className="pf-tag">{kind === 'future' ? 'FUT' : 'MKT'}</i>{section}<small className="section-count">{markets.length} {kind === 'future' ? 'futures' : 'markets'}</small></h2>
          <label className="section-sort">
            <select value={sort} onChange={(event) => setSort(event.target.value)} aria-label="Sort markets">
              {SECTION_SORTS.map((item) => <option key={item} value={item}>{item}</option>)}
            </select>
          </label>
        </div>
        {current ? (
          <FeaturedCard
            key={current.ticker}
            market={current}
            fills={fills}
            marketPrices={marketPrices}
            markets={markets}
            getPublic={getPublic}
            onOpen={() => onSelect(current.ticker)}
            nav={featured.length > 1 ? (
              <span className="featured-nav">
                <button type="button" aria-label="Previous market" onClick={() => setFeaturedIndex((featuredIndex + featured.length - 1) % featured.length)}><ChevronDown size={14} className="nav-prev" /></button>
                <em>{(featuredIndex % featured.length) + 1} of {featured.length}</em>
                <button type="button" aria-label="Next market" onClick={() => setFeaturedIndex((featuredIndex + 1) % featured.length)}><ChevronDown size={14} className="nav-next" /></button>
              </span>
            ) : null}
          />
        ) : null}
        {filter && !rest.length && <div className="loading-panel">No markets match this filter.</div>}
        {rest.length > 0 && (
          <MarketCollection view={view} kind={kind} gridClass="market-grid section-grid" markets={rest} fills={fills} marketPrices={marketPrices} section={section} onSelect={onSelect} />
        )}
      </div>
    </div>
  )
}

function MarketCard({ market, fills, marketPrices, section, onClick }) {
  const price = marketPrices[market.ticker] || impliedPrice(market, fills)
  const cardMarket = {
    id: market.ticker,
    question: cardMarketTitle(market),
    category: section === 'Trending' ? binaryCardCategory(market) : section,
    yes: price,
    change: 0,
    yesAsk: price,
    noAsk: 100 - price,
    settle: marketSettlement(market),
    traded: !market.catalogOnly,
  }
  return <BinaryCard market={cardMarket} onBuy={onClick} onOpen={onClick} />
}

function FuturesDashboard({ loading, futures, fills, marketPrices, onSelect, searchQuery }) {
  const [section, setSection] = useState('Trending')
  const [view, setView] = useMarketView()
  const onOpenSection = setSection
  const matching = futures.filter((market) => marketMatchesSearch(market, searchQuery))
  const rows = matching.filter((market) => contractSection(market) === section)
  return (
    <main className="dashboard-page">
      <style>{CARD_CSS}</style>
      <style>{LIST_CSS}</style>
      <nav className="category-nav" aria-label="Futures categories">
        {MARKET_SECTIONS.map((item) => <button className={section === item ? 'category-link active' : 'category-link'} type="button" key={item} onClick={() => setSection(item)}>{item}</button>)}
      </nav>
      <ViewToggle view={view} onChange={setView} />

      {loading ? (
        <div className="loading-panel"><Loader2 className="spin" /> Loading Sarvaex futures...</div>
      ) : !matching.length ? (
        <div className="loading-panel">{searchQuery.trim() ? 'No futures match your search.' : 'No futures are open yet.'}</div>
      ) : section === 'Trending' ? (
        buildTrendingSections(matching, fills).map((group) => (
          <section className="trending-section" key={group.section} aria-label={group.section}>
            <div className="trending-section-head">
                <h2 className="trending-section-title"><button type="button" onClick={() => onOpenSection(group.section)}>{group.section}<ChevronRight size={22} aria-hidden="true" /></button></h2>
                <small className="section-count">{group.markets.length} markets</small>
                <button type="button" className="view-all" onClick={() => onOpenSection(group.section)}>View all →</button>
              </div>
            <MarketCollection view={view} kind="future" markets={group.markets} fills={fills} marketPrices={marketPrices} section={section} onSelect={onSelect} />
          </section>
        ))
      ) : (
        <SectionView key={section} kind="future" section={section} markets={rows} fills={fills} marketPrices={marketPrices} onSelect={onSelect} view={view} />
      )}
    </main>
  )
}

function FutureCard({ market, fills, marketPrices, onClick }) {
  const price = marketPrices[market.ticker] || impliedPrice(market, fills)
  const min = Number(market.min_price_ticks ?? market.minPriceTicks ?? 0)
  const max = Number(market.max_price_ticks ?? market.maxPriceTicks ?? Math.max(price, 1))
  const position = max > min ? Math.max(0, Math.min(100, ((price - min) / (max - min)) * 100)) : 50
  return (
    <article className="smc" role="button" tabIndex="0" onClick={onClick} onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onClick() } }}>
      <div className="smc-top">
        <span className="smc-cat">
          <img className="smc-logo" src={`/SarvaeX_contract_logos/logos/${encodeURIComponent(market.ticker)}.svg`} alt="" loading="lazy" onError={(event) => { event.currentTarget.style.display = 'none' }} />
          {binaryCardCategory(market)}
        </span>
        <span className="smc-exp">{formatDate(market.close_at || market.closeAt || market.expected_resolution_at)}</span>
      </div>
      <div className="smc-q" title={cardMarketTitle(market)}>{cardMarketTitle(market)}</div>
      <div className="smc-val"><b>{formatFuturePrice(market, price)}</b></div>
      <div className="smc-track"><div className="smc-fill" style={{ width: `${position}%` }} /><div className="smc-mark" style={{ left: `${position}%` }} /></div>
      <div className="smc-ends"><span>{formatFuturePrice(market, min)}</span><span>{formatFuturePrice(market, max)}</span></div>
    </article>
  )
}


// Whether the Markets list is showing beside the terminal. Closed by default so
// the chart, book and ticket get the width; remembered between visits, and the
// M key toggles it (ignored while typing in a field).
function useWatchlistOpen() {
  const [open, setOpen] = useState(false)
  const toggle = useCallback(() => setOpen((value) => !value), [])
  useEffect(() => {
    const onKey = (event) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return
      if (event.key === 'Escape') { setOpen(false); return }
      if (event.key !== 'm' && event.key !== 'M') return
      const el = event.target
      if (el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName))) return
      event.preventDefault()
      toggle()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [toggle])
  return [open, toggle]
}

// Markets list as a slide-in side modal: search box, category chips, bookmarked first, picking a market closes it.
function MarketsDrawer({ open, onClose, markets, selectedTicker, onSelect, prices = {}, fills = [], pinnedTickers = [] }) {
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('All')
  if (!open) return null
  const pinned = new Set(pinnedTickers)
  const categories = ['All', ...new Set(markets.map(binaryCardCategory))].slice(0, 7)
  const q = query.trim().toLowerCase()
  const shown = markets.filter((m) => (category === 'All' || binaryCardCategory(m) === category) && (!q || `${m.question || ''} ${m.underlying || ''} ${m.ticker}`.toLowerCase().includes(q)))
  const futures = markets.some(isFutureMarket)
  const item = (m) => {
    const px = prices[m.ticker]
    const cents = px == null ? null : Math.max(1, Math.min(99, Math.round(Number(px))))
    return (
      <button type="button" key={m.ticker} className={m.ticker === selectedTicker ? 'mk-item active' : 'mk-item'} onClick={() => { onSelect(m.ticker); onClose() }}>
        <ContractLogo market={m} className="watch-icon" />
        <span className="mk-name"><b>{String(m.question || m.underlying || m.ticker).replace(/^Underlying:\s*/i, '')}</b><small>{m.ticker}</small></span>
        {isFutureMarket(m)
          ? <span className="mk-px">{fills.some((f) => f.ticker === m.ticker) ? formatFuturePrice(m, impliedPrice(m, fills)) : '--'}</span>
          : <span className="mk-px"><i className="yes">{cents == null ? '—' : `${cents}¢`}</i><i className="no">{cents == null ? '—' : `${100 - cents}¢`}</i></span>}
      </button>
    )
  }
  const marked = shown.filter((m) => pinned.has(m.ticker))
  const rest = shown.filter((m) => !pinned.has(m.ticker))
  return createPortal(
    <>
      <div className="mk-scrim" onClick={onClose} />
      <aside className="mk-drawer" role="dialog" aria-label="Markets">
        <div className="mk-head">
          <span><i className="pf-tag">MKT</i>Markets<small>{markets.length} open</small></span>
          <button type="button" onClick={onClose} aria-label="Close markets"><kbd>M</kbd><X size={14} /></button>
        </div>
        <div className="mk-tools">
          <label className="mk-find"><Search size={13} /><input autoFocus value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Filter by name or code" aria-label="Filter markets" /></label>
          <div className="mk-chips">{categories.map((c) => <button type="button" key={c} className={c === category ? 'active' : ''} onClick={() => setCategory(c)}>{c}</button>)}</div>
        </div>
        <div className="mk-list">
          {marked.length > 0 && <div className="mk-group">Bookmarked</div>}
          {marked.map(item)}
          {rest.length > 0 && <div className="mk-group">All {futures ? 'futures' : 'markets'}</div>}
          {rest.map(item)}
          {!shown.length && <div className="mk-group">No matches</div>}
        </div>
      </aside>
    </>, document.body)
}

function TerminalToolbar({ open, onToggle, markets, selectedTicker, onSelect, onBack, backLabel, prices, fills, pinnedTickers }) {
  const index = markets.findIndex((item) => item.ticker === selectedTicker)
  const step = (delta) => {
    if (!markets.length) return
    const from = index < 0 ? 0 : index
    onSelect(markets[(from + delta + markets.length) % markets.length].ticker)
  }
  return (
    <div className="terminal-toolbar">
      <button type="button" className={open ? 'markets-toggle active' : 'markets-toggle'} aria-haspopup="true" aria-expanded={open} aria-keyshortcuts="M" onClick={onToggle}>
        <ListIcon size={14} />Markets<kbd aria-hidden="true">M</kbd>
      </button>
      <button className="back-btn" type="button" onClick={onBack}><ArrowLeft size={14} /> {backLabel}</button>
      <span className="terminal-toolbar-gap" />
      <button type="button" className="markets-step" aria-label="Previous market" onClick={() => step(-1)}><ChevronLeft size={14} /></button>
      {index >= 0 && <span className="markets-count">{index + 1} of {markets.length}</span>}
      <button type="button" className="markets-step" aria-label="Next market" onClick={() => step(1)}><ChevronRight size={14} /></button>
      <MarketsDrawer open={open} onClose={onToggle} markets={markets} selectedTicker={selectedTicker} onSelect={onSelect} prices={prices} fills={fills} pinnedTickers={pinnedTickers} />
    </div>
  )
}

// Settles on / closes in / pays (or band) strip under the title, with the full
// oracle and settlement details folded behind "Read the rule".
function MarketInfoStrip({ market }) {
  const [open, setOpen] = useState(false)
  const [now] = useState(() => Date.now())
  const future = isFutureMarket(market)
  const closeSeconds = epochSeconds(market?.close_at || market?.closeAt)
  const days = closeSeconds ? Math.ceil((closeSeconds * 1000 - now) / 86400000) : null
  const resolution = formatDate(market?.expected_resolution_at || market?.expectedResolutionAt)
  const source = market?.settlement_source || market?.settlementSource || 'Not published'
  return (
    <section className="info-strip-wrap">
      <div className="info-strip">
        <div><span>Settles on</span><strong>{source}{resolution ? `, ${resolution}` : ''}</strong></div>
        <div><span>{days != null && days < 0 ? 'Trading closed' : days != null ? `Closes in ${days} day${days === 1 ? '' : 's'}` : 'Trading closes'}</span><strong>{formatDate(market?.close_at || market?.closeAt) || '—'}</strong></div>
        {future
          ? <div><span>Band (floor – cap)</span><strong>{formatFutureRange(market)}</strong></div>
          : <div><span>Pays if Yes</span><strong>$1.00 / contract</strong></div>}
        <button type="button" className="info-rule-btn" aria-expanded={open} onClick={() => setOpen((value) => !value)}>Read the rule <ChevronRight size={13} className={open ? 'open' : ''} /></button>
      </div>
      {open && <OracleDetails market={market} />}
    </section>
  )
}

const SIDE_TABS = {
  book: 'Order book',
  positions: 'Positions',
  orders: 'Orders',
  trades: 'Trades',
  balance: 'Balance',
  margin: 'Margin',
}
// Code (shown when the tab is not selected), one-line description and icon for the add-menu.
const SIDE_META = {
  book: { code: 'OB', desc: 'Bids and asks for this market' },
  positions: { code: 'PS', desc: 'What you hold, with P&L', icon: <><rect x="2" y="3" width="10" height="8" fill="none" stroke="currentColor" /><path d="M2 6h10" stroke="currentColor" /></> },
  orders: { code: 'OR', desc: 'Your resting orders', icon: <path d="M3 4h8M3 7h8M3 10h5" stroke="currentColor" /> },
  trades: { code: 'TR', desc: 'Latest fills in this market', icon: <path d="M2 5h9l-2-2M12 9H3l2 2" fill="none" stroke="currentColor" /> },
  balance: { code: 'BL', desc: 'Cash, held and available', icon: <path d="M7 2v10M9.5 4.5H6a1.5 1.5 0 0 0 0 3h2a1.5 1.5 0 0 1 0 3H4.5" fill="none" stroke="currentColor" /> },
  margin: { code: 'MG', desc: 'Requirement and headroom', icon: <><path d="M2 11a5 5 0 0 1 10 0" fill="none" stroke="currentColor" /><path d="M7 11l2.5-3.5" stroke="currentColor" /></> },
}
const SIDE_MENU_ORDER = ['positions', 'orders', 'trades', 'balance', 'margin']
const SIDE_MENU_WIDTH = 268
const SIDE_TABS_KEY = 'sx.sidepanel.v1'
const SIDE_SIZE_KEY = 'sx.sidepanel.size.v1'
const SIDE_W = { min: 260, max: 640 }
const SIDE_H = { min: 160, max: 1400 }
const clampSize = (value, { min, max }) => Math.max(min, Math.min(max, Math.round(value)))

function loadSideSize() {
  try {
    const saved = JSON.parse(localStorage.getItem(SIDE_SIZE_KEY) || 'null')
    return {
      w: Number.isFinite(saved?.w) ? clampSize(saved.w, SIDE_W) : null,
      h: Number.isFinite(saved?.h) ? clampSize(saved.h, SIDE_H) : null,
    }
  } catch {
    return { w: null, h: null }
  }
}

function loadSideTabs() {
  try {
    const saved = JSON.parse(localStorage.getItem(SIDE_TABS_KEY) || 'null')
    const open = Array.isArray(saved?.open) ? saved.open.filter((id) => SIDE_TABS[id] && id !== 'book') : []
    return { open: ['book', ...open], active: SIDE_TABS[saved?.active] && (saved.active === 'book' || open.includes(saved.active)) ? saved.active : 'book' }
  } catch {
    return { open: ['book'], active: 'book' }
  }
}

// The right-hand panel above the ticket: Order book by default, and the user
// can add Positions / Orders / Trades / Balance / Margin through the + button.
function SidePanelTabs({ book, fills, market, account }) {
  const [tabs, setTabs] = useState(loadSideTabs)
  const [adding, setAdding] = useState(false)
  const [menuPos, setMenuPos] = useState({ left: 0, top: 0, arrow: 14 })
  const [kb, setKb] = useState(0)
  const addRef = useRef(null)
  const menuRef = useRef(null)
  const panelRef = useRef(null)
  const bodyRef = useRef(null)
  const [size, setSize] = useState(loadSideSize)

  const saveSize = (next) => {
    setSize(next)
    try { localStorage.setItem(SIDE_SIZE_KEY, JSON.stringify(next)) } catch { /* storage unavailable */ }
  }
  // The width is a CSS variable on the terminal grid, so the chart column takes whatever is left.
  useEffect(() => {
    const page = panelRef.current?.closest('.terminal-page')
    if (!page) return undefined
    if (size.w) page.style.setProperty('--sp-w', `${size.w}px`)
    else page.style.removeProperty('--sp-w')
    return () => page.style.removeProperty('--sp-w')
  }, [size.w])
  const currentWidth = () => panelRef.current?.getBoundingClientRect().width || 340
  const currentHeight = () => bodyRef.current?.getBoundingClientRect().height || 400
  // Drag handle: `axis` is 'w' (left edge, drag left to widen) or 'h' (bottom edge, drag down to grow).
  const startDrag = (axis) => (event) => {
    event.preventDefault()
    const handle = event.currentTarget
    handle.setPointerCapture?.(event.pointerId)
    const startX = event.clientX
    const startY = event.clientY
    const startW = currentWidth()
    const startH = currentHeight()
    let last = size
    const move = (e) => {
      last = axis === 'w'
        ? { ...size, w: clampSize(startW + (startX - e.clientX), SIDE_W) }
        : { ...size, h: clampSize(startH + (e.clientY - startY), SIDE_H) }
      setSize(last)
    }
    const up = () => {
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('pointerup', up)
      handle.removeEventListener('pointercancel', up)
      saveSize(last)
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('pointerup', up)
    handle.addEventListener('pointercancel', up)
  }
  const nudge = (axis) => (event) => {
    const step = event.shiftKey ? 60 : 20
    const sign = event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : 0
    if (!sign) return
    event.preventDefault()
    if (axis === 'w') saveSize({ ...size, w: clampSize(currentWidth() - sign * step, SIDE_W) })
    else saveSize({ ...size, h: clampSize(currentHeight() + sign * step, SIDE_H) })
  }
  const resetSize = (axis) => saveSize(axis === 'w' ? { ...size, w: null } : { ...size, h: null })

  const save = (next) => {
    setTabs(next)
    try { localStorage.setItem(SIDE_TABS_KEY, JSON.stringify({ open: next.open.filter((id) => id !== 'book'), active: next.active })) } catch { /* storage unavailable */ }
  }
  // Picking a panel that is already a tab just switches to it.
  const pick = (id) => { setAdding(false); save({ open: tabs.open.includes(id) ? tabs.open : [...tabs.open, id], active: id }) }
  const toggleMenu = () => {
    if (!adding && addRef.current) {
      const rect = addRef.current.getBoundingClientRect()
      const left = Math.max(8, Math.min(rect.right - SIDE_MENU_WIDTH, window.innerWidth - SIDE_MENU_WIDTH - 8))
      setMenuPos({ left, top: rect.bottom + 6, arrow: Math.max(8, left + SIDE_MENU_WIDTH - (rect.left + rect.width / 2) - 5) })
      setKb(0)
    }
    setAdding((value) => !value)
  }
  const counts = {
    positions: (account.positions || []).filter((position) => positionQty(position) !== 0).length,
    orders: (account.orders || []).filter((order) => activeOrderStatus(order.status)).length,
  }
  const close = (id) => {
    const open = tabs.open.filter((tab) => tab !== id)
    save({ open, active: tabs.active === id ? 'book' : tabs.active })
  }

  // The key handler lives for as long as the menu is open, so it reads the latest pick and row through refs.
  const pickRef = useRef(pick)
  const kbRef = useRef(kb)
  useEffect(() => { pickRef.current = pick; kbRef.current = kb })

  useEffect(() => {
    if (!adding) return undefined
    const away = (event) => { if (!addRef.current?.contains(event.target) && !menuRef.current?.contains(event.target)) setAdding(false) }
    const dismiss = () => setAdding(false)
    const keys = (event) => {
      const last = SIDE_MENU_ORDER.length
      if (event.key === 'Escape') { setAdding(false); addRef.current?.querySelector('button')?.focus() }
      else if (event.key === 'ArrowDown') { event.preventDefault(); setKb((value) => (value + 1) % last) }
      else if (event.key === 'ArrowUp') { event.preventDefault(); setKb((value) => (value + last - 1) % last) }
      else if (event.key === 'Enter') { event.preventDefault(); pickRef.current(SIDE_MENU_ORDER[kbRef.current]) }
      else if (/^[1-5]$/.test(event.key)) pickRef.current(SIDE_MENU_ORDER[Number(event.key) - 1])
    }
    document.addEventListener('mousedown', away)
    document.addEventListener('keydown', keys)
    window.addEventListener('resize', dismiss)
    window.addEventListener('scroll', dismiss, true)
    return () => {
      document.removeEventListener('mousedown', away)
      document.removeEventListener('keydown', keys)
      window.removeEventListener('resize', dismiss)
      window.removeEventListener('scroll', dismiss, true)
    }
  }, [adding])

  return (
    <div className={size.h ? 'side-panel sized' : 'side-panel'} ref={panelRef}>
      <div
        className="side-resize side-resize-w"
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize chart and side panel"
        title="Drag to resize · double-click to reset"
        tabIndex={0}
        onPointerDown={(event) => startDrag('w')(event)}
        onDoubleClick={() => resetSize('w')}
        onKeyDown={(event) => nudge('w')(event)}
      />
      <div className="side-tabs">
        <div className="side-tablist" role="tablist" data-n={tabs.open.length}>
          {tabs.open.map((id) => {
            const selected = tabs.active === id
            return (
              <button key={id} type="button" role="tab" aria-selected={selected} className="side-tab" title={SIDE_TABS[id]} onClick={() => save({ ...tabs, active: id })}>
                <i className="side-code">{SIDE_META[id].code}</i>
                <span className="side-nm">{SIDE_TABS[id]}</span>
                {counts[id] ? <span className="side-count">{counts[id]}</span> : null}
                {id !== 'book' ? <span className="side-x" role="button" aria-label={`Close ${SIDE_TABS[id]}`} onClick={(event) => { event.stopPropagation(); close(id) }}>×</span> : null}
              </button>
            )
          })}
        </div>
        <div className="side-addwrap" ref={addRef}>
          <button type="button" className={adding ? 'side-tact side-add on' : 'side-tact side-add'} aria-haspopup="menu" aria-expanded={adding} aria-label={adding ? 'Close menu' : 'Add a panel'} title="Add a panel" onClick={toggleMenu}>
            <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1v10M1 6h10" stroke="currentColor" strokeWidth="1.4" /></svg>
          </button>
        </div>
        {adding ? createPortal(
          <div className="side-menu" role="menu" aria-label="Add a panel" ref={menuRef} style={{ left: menuPos.left, top: menuPos.top, '--arrow': `${menuPos.arrow}px` }}>
            <div className="side-menu-h"><span>Add a panel</span><span>Key</span></div>
            {SIDE_MENU_ORDER.map((id, index) => (
              <button key={id} type="button" role="menuitem" className={index === kb ? 'side-item kb' : 'side-item'} onMouseEnter={() => setKb(index)} onClick={() => pick(id)}>
                <span className="side-ico"><svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">{SIDE_META[id].icon}</svg></span>
                <span><span className="side-name">{SIDE_TABS[id]}</span><span className="side-desc">{SIDE_META[id].desc}</span></span>
                <span className="side-meta">{tabs.open.includes(id) ? <i className="side-badge">Open</i> : null}<i className="side-key">{index + 1}</i></span>
              </button>
            ))}
            <div className="side-menu-f"><span><b>↑↓</b> move · <b>Enter</b> open</span><span><b>Esc</b> close</span></div>
          </div>,
          document.body,
        ) : null}
      </div>
      <div className="side-panel-body" ref={bodyRef} style={size.h ? { height: size.h } : undefined}>
        {tabs.active === 'book' ? book : <SideTabBody id={tabs.active} fills={fills} market={market} account={account} />}
      </div>
      <div
        className="side-resize side-resize-h"
        role="separator"
        aria-orientation="horizontal"
        aria-label="Resize side panel height"
        title="Drag to resize · double-click to reset"
        tabIndex={0}
        onPointerDown={(event) => startDrag('h')(event)}
        onDoubleClick={() => resetSize('h')}
        onKeyDown={(event) => nudge('h')(event)}
      />
    </div>
  )
}

// Panel bodies follow orderbook-tabs-design.html: tables for Positions / Orders / Trades, big figure + rows for
// Balance / Margin. Anything the API does not give us shows "—".
const sideTime = (ts) => {
  const d = new Date(ts)
  return Number.isNaN(d.getTime()) ? '—' : [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join(':')
}
const sideUsd = (micro) => (micro == null || Number.isNaN(Number(micro)) ? '—' : formatUSDC(micro))
const sideSigned = (micro) => (micro == null ? '—' : `${micro < 0 ? '−' : '+'}${formatUSDC(Math.abs(micro))}`)
const sideTone = (micro) => (micro > 0 ? 'metal' : micro < 0 ? 'rose' : '')

function SideKV({ label, value, tone }) {
  return <div className="sx-kv"><span>{label}</span><b className={tone || ''}>{value}</b></div>
}

function SideTabBody({ id, fills, market, account }) {
  const { authed, balance, positions = [], orders = [], margin, marketPrices = {}, marketByTicker = {}, onSelectMarket, onCancelOrder } = account
  const nameOf = (ticker) => { const m = marketByTicker[ticker]; return m ? cardMarketTitle(m) : ticker }
  if (!authed && (id === 'positions' || id === 'orders')) return <div className="sx-empty">Sign in to see your {SIDE_TABS[id].toLowerCase()}.</div>

  if (id === 'trades') {
    const scalar = isFutureMarket(market)
    const latest = [...fills].sort((a, b) => Number(b.global_seq || b.globalSeq || b.seq || 0) - Number(a.global_seq || a.globalSeq || a.seq || 0)).slice(0, 14)
    if (!latest.length) return <div className="sx-empty">No trades in this market yet.</div>
    return (
      <table className="sx-tbl">
        <thead><tr><th>Time</th><th>Side</th><th>Price</th><th>Qty</th></tr></thead>
        <tbody>{latest.map((fill) => {
          const no = (fill.aggressor_side ?? fill.aggressorSide) === 'NO' || (fill.aggressor_side ?? fill.aggressorSide) === 2
          const price = fill.price_ticks ?? fill.priceTicks
          return (
            <tr key={fill.fill_id || fill.fillId || `${fill.global_seq || fill.globalSeq}-${price}-${fill.count}`}>
              <td>{sideTime(fill.ts)}</td>
              <td>{scalar ? <span>{futuresFillLabel(fill)}</span> : <span className={no ? 'rose' : 'metal'}>{no ? 'No' : 'Yes'}</span>}</td>
              <td>{scalar ? formatFuturePrice(market, price) : `${price}¢`}</td>
              <td>{fill.count}</td>
            </tr>
          )
        })}</tbody>
      </table>
    )
  }

  if (id === 'positions') {
    const open = positions.filter((position) => positionQty(position) !== 0)
    if (!open.length) return <div className="sx-empty">No open positions.</div>
    return (
      <table className="sx-tbl">
        <thead><tr><th>Market</th><th>Qty</th><th>P&amp;L</th></tr></thead>
        <tbody>{open.map((position) => {
          const m = marketByTicker[position.ticker]
          const qty = positionQty(position)
          const scalar = isFutureMarket(m)
          const pnl = livePnlMicro(position, marketPrices[position.ticker] || 0, m)
          const cost = Math.abs(qty) * positionAvgMicro(position)
          return (
            <tr key={position.ticker} className="sx-click" onClick={() => onSelectMarket?.(position.ticker)}>
              <td>{nameOf(position.ticker)}<span className="sx-s">{position.ticker} · {scalar ? futuresPositionLabel(qty) : qty > 0 ? 'Yes' : 'No'}</span></td>
              <td>{Math.abs(qty)}<span className="sx-s">avg {scalar ? formatFuturePrice(m, avgPriceTicks(position)) : `${Math.round(positionAvgMicro(position) / 10000)}¢`}</span></td>
              <td><span className={sideTone(pnl)}>{sideSigned(pnl)}</span><span className="sx-s">{cost > 0 ? `${pnl < 0 ? '−' : '+'}${Math.abs((pnl / cost) * 100).toFixed(1)}%` : '—'}</span></td>
            </tr>
          )
        })}</tbody>
      </table>
    )
  }

  if (id === 'orders') {
    const active = orders.filter((order) => activeOrderStatus(order.status)).slice(0, 20)
    if (!active.length) return <div className="sx-empty">No open orders.</div>
    return (
      <table className="sx-tbl">
        <thead><tr><th>Order</th><th>Price</th><th>Left</th><th /></tr></thead>
        <tbody>{active.map((order, index) => {
          const m = marketByTicker[order.ticker]
          const scalar = isFutureMarket(m)
          const rawPrice = order.price_ticks || order.priceTicks
          const intent = binaryIntent(order, rawPrice)
          const total = Number(order.count ?? order.qty ?? order.original_count ?? 0)
          const filled = Number(order.filled_count ?? order.filledCount ?? 0)
          const left = Number(order.remaining_count ?? order.remainingCount ?? (total ? total - filled : 0))
          const tif = order.time_in_force ?? order.timeInForce
          return (
            <tr key={order.order_id || order.orderId || index}>
              <td><span className={intent.action === 'Sell' ? 'rose' : 'metal'}>{scalar ? futuresOrderLabel(order) : `${intent.action} ${intent.side}`}</span><span className="sx-s">{nameOf(order.ticker)}{tif && typeof tif === 'string' ? ` · ${tif}` : ''}</span></td>
              <td>{scalar ? formatFuturePrice(m, rawPrice) : `${intent.ticks}¢`}</td>
              <td>{total ? `${left}/${total}` : left || '—'}</td>
              <td><button type="button" className="sx-cancel" aria-label="Cancel order" disabled={!onCancelOrder} onClick={() => onCancelOrder?.(order)}>×</button></td>
            </tr>
          )
        })}</tbody>
      </table>
    )
  }

  // Balance and Margin share the account figures.
  const cash = Number(balance?.cash_micro_usdc ?? balance?.cashMicroUsdc ?? 0)
  const held = Number(balance?.held_micro_usdc ?? balance?.heldMicroUsdc ?? 0)
  const have = authed && balance != null
  const open = positions.filter((position) => positionQty(position) !== 0)
  const posValue = open.reduce((t, p) => t + positionValueMicro(p, marketPrices[p.ticker] || 0, marketByTicker[p.ticker]), 0)
  const unreal = open.reduce((t, p) => t + livePnlMicro(p, marketPrices[p.ticker] || 0, marketByTicker[p.ticker]), 0)

  if (id === 'balance') {
    return (
      <>
        <div className="sx-bigline"><span className="sx-label">Available to trade</span><strong>{have ? formatUSDC(cash) : '—'}</strong></div>
        <SideKV label="Cash" value={have ? formatUSDC(cash + held) : '—'} />
        <SideKV label="Held in open orders" value={have ? formatUSDC(held) : '—'} />
        <SideKV label="Position value" value={have ? formatUSDC(posValue) : '—'} />
        <SideKV label="Unrealised P&L" value={have ? sideSigned(unreal) : '—'} tone={sideTone(unreal)} />
      </>
    )
  }

  if (id === 'margin') {
    const initial = authed && margin ? Number(margin.total_margin_micro_usdc) : null
    const equity = have ? cash + held + unreal : null
    const used = initial != null && equity > 0 ? `${Math.round((initial / equity) * 100)}%` : '—'
    return (
      <>
        <div className="sx-bigline"><span className="sx-label">Margin used</span><strong>{used}</strong></div>
        <SideKV label="Equity" value={sideUsd(equity)} />
        <SideKV label="Initial requirement" value={sideUsd(initial)} />
        <SideKV label="Maintenance requirement" value="—" />
        <SideKV label="Headroom" value={initial != null && equity != null ? formatUSDC(equity - initial) : '—'} tone="metal" />
      </>
    )
  }
  return null
}

// The selected market's order book, polled on its own so it does not wait behind the market list and fills.
// Answers are kept per ticker (a slow reply for the previous market can never paint over the new one), the last
// good book stays up through a failed or momentarily empty reply, and nothing is shown for a different market.
function useLiveOrderBook(ticker, api) {
  const [state, setState] = useState({ ticker: null, book: null })
  useEffect(() => {
    if (!ticker) return undefined
    let alive = true
    let empties = 0
    const load = async () => {
      if (typeof document !== 'undefined' && document.hidden) return
      try {
        const book = await api(`/v1/markets/${ticker}/orderbook?depth=12`, { auth: false })
        if (!alive) return
        const levels = (book?.bids?.length || 0) + (book?.asks?.length || 0)
        empties = levels ? 0 : empties + 1
        // One empty reply is usually a blip; accept an empty book only if it repeats.
        setState((cur) => (levels || empties >= 3 || cur.ticker !== ticker ? { ticker, book } : cur))
      } catch { /* keep the last book; the next poll retries */ }
    }
    load()
    const id = setInterval(load, LIVE_TRADE_REFRESH_MS)
    const onVisible = () => { if (!document.hidden) load() }
    document.addEventListener('visibilitychange', onVisible)
    return () => { alive = false; clearInterval(id); document.removeEventListener('visibilitychange', onVisible) }
  }, [ticker, api])
  return state.ticker === ticker ? state.book : null
}

function MarketDetail({ market, watchlist, marketPrices, getPublic, onSelect, orderbook, fills, position, authed, busy, onBack, onTrade, pinnedTickers, onTogglePin, account }) {
  const [watchlistOpen, toggleWatchlist] = useWatchlistOpen()
  const bestBid = Number(orderbook?.bids?.[0]?.price_ticks || orderbook?.bids?.[0]?.priceTicks || 0)
  const bestAsk = Number(orderbook?.asks?.[0]?.price_ticks || orderbook?.asks?.[0]?.priceTicks || 0)
  const last = Number(fills?.[fills.length - 1]?.price_ticks || fills?.[fills.length - 1]?.priceTicks || bestAsk || bestBid || 50)
  const quotes = outcomeQuotes(orderbook)
  // A click on a price (book or contract row) fills in the trade ticket.
  const [preset, setPreset] = useState(null)
  // The ticket's Yes/No choice also decides which side of the book is shown.
  const [outcome, setOutcome] = useState('YES')
  const pick = (next) => {
    setPreset({ ...next, key: Date.now() })
    document.querySelector('#trade-ticket')?.scrollIntoView({ behavior: 'smooth', block: 'nearest' })
  }

  return (
    <main className="detail-page terminal-page v11 watch-closed">
      <section className="market-main">
        <TerminalToolbar open={watchlistOpen} onToggle={toggleWatchlist} markets={watchlist} selectedTicker={market.ticker} onSelect={onSelect} onBack={onBack} backLabel="All markets" prices={marketPrices} pinnedTickers={pinnedTickers} />
        <div className="detail-heading">
          <ContractLogo market={market} className="market-avatar xl" />
          <div>
            <p className="crumb">{market.series_ticker || market.seriesTicker || 'Sarvaex'} · {market.kind === 2 ? 'Futures' : 'Yes/No Event Contract'}</p>
            <h1>{market.question || market.underlying || market.ticker}</h1>
          </div>
          <div className="heading-actions"><Share2 size={18} /><Link2 size={18} /><button className={pinnedTickers?.includes(market.ticker) ? 'pin-btn active' : 'pin-btn'} type="button" title={pinnedTickers?.includes(market.ticker) ? 'Unpin market' : 'Pin market'} aria-label={pinnedTickers?.includes(market.ticker) ? 'Unpin market' : 'Pin market'} onClick={() => onTogglePin?.(market.ticker)}><Bookmark size={18} /></button></div>
        </div>

        <div className="metric-row">
          <span className="metric-chance"><strong>{last}%</strong> chance of Yes</span>
          <span>Last traded: <strong>{last}¢</strong></span>
          {formatDate(market.close_at || market.closeAt || market.expected_resolution_at) && <span><Clock3 size={15} /> {formatDate(market.close_at || market.closeAt || market.expected_resolution_at)}</span>}
          <span><Activity size={15} /> {fills.length} recent fills</span>
        </div>

        <MarketInfoStrip market={market} />

        {market.kind === 2
          ? <PriceFlowChart key={market.ticker} market={market} markets={watchlist} fills={fills} bestBid={bestBid} bestAsk={bestAsk} getPublic={getPublic} />
          : <section className="binary-chart-shell"><ProbabilityChart market={market} markets={watchlist} prices={marketPrices} getPublic={getPublic} /></section>}

        <EventLadder market={market} markets={watchlist} prices={marketPrices} onSelect={onSelect} getPublic={getPublic} liveBook={orderbook}
          renderBook={(m, book, active) => {
            const one = outcomeBook(book, 'YES')
            return <BookLadder asks={[...one.asks].reverse()} bids={one.bids} spreadLabel={`${spread(one)}¢`} market={m} onPick={active ? (type, price) => pick(ticketPreset('YES', type, price)) : undefined} />
          }} />

        <section className="contracts-table">
          <ContractRow outcome="YES" chance={bestAsk || last} quote={quotes.YES} onPick={pick} />
          <ContractRow outcome="NO" chance={100 - (bestBid || last)} quote={quotes.NO} onPick={pick} />
        </section>

        <section className="lower-grid">
          <SidePanelTabs book={<OrderBook book={orderbook} market={market} onPick={pick} outcome={outcome} onOutcomeChange={setOutcome} />} fills={fills} market={market} account={account} />
          <RecentTrades fills={fills} market={market} />
        </section>
      </section>

      <aside className="trade-side">
        <div className="trade-ticket-column">
          <TradeTicket
            market={market}
            bestBid={bestBid}
            bestAsk={bestAsk}
            authed={authed}
            busy={busy}
            onTrade={onTrade}
            preset={preset}
            outcome={outcome}
            onOutcomeChange={setOutcome}
          />
          <PositionSnapshot position={position} mark={last} market={market} authed={authed} />
        </div>
      </aside>
    </main>
  )
}

function FutureDetail({ market, watchlist, watchlistFills, onSelect, orderbook, fills, position, authed, busy, onBack, onTrade, pinnedTickers, onTogglePin, account }) {
  const [watchlistOpen, toggleWatchlist] = useWatchlistOpen()
  const [chartPeriod, setChartPeriod] = useState('1h')
  const bestBid = Number(orderbook?.bids?.[0]?.price_ticks || orderbook?.bids?.[0]?.priceTicks || 0)
  const bestAsk = Number(orderbook?.asks?.[0]?.price_ticks || orderbook?.asks?.[0]?.priceTicks || 0)
  const last = Number(fills?.[fills.length - 1]?.price_ticks || fills?.[fills.length - 1]?.priceTicks || midpoint(bestBid, bestAsk) || futureFallbackTicks(market))
  const multiplier = Number(market.multiplier_micro_per_display_unit ?? market.multiplierMicroPerDisplayUnit ?? market.multiplier_micro_usdc ?? market.multiplierMicroUsdc ?? 0)

  return (
    <main className="detail-page terminal-page v11 watch-closed">
      <section className="market-main">
        <TerminalToolbar open={watchlistOpen} onToggle={toggleWatchlist} markets={watchlist} selectedTicker={market.ticker} onSelect={onSelect} onBack={onBack} backLabel="All futures" fills={watchlistFills} pinnedTickers={pinnedTickers} />
        <div className="detail-heading">
          <ContractLogo market={market} className="market-avatar xl" />
          <div>
            <p className="crumb">{market.series_ticker || market.seriesTicker || 'Sarvaex'} · Futures</p>
            <h1>{market.question || market.underlying || market.ticker}</h1>
          </div>
          <div className="heading-actions"><Share2 size={18} /><Link2 size={18} /><button className={pinnedTickers?.includes(market.ticker) ? 'pin-btn active' : 'pin-btn'} type="button" title={pinnedTickers?.includes(market.ticker) ? 'Unpin market' : 'Pin market'} aria-label={pinnedTickers?.includes(market.ticker) ? 'Unpin market' : 'Pin market'} onClick={() => onTogglePin?.(market.ticker)}><Bookmark size={18} /></button></div>
        </div>

        <div className="metric-row">
          <span>Current price: <strong>{formatFuturePrice(market, last)}</strong></span>
          {formatDate(market.close_at || market.closeAt || market.expected_resolution_at) && <span><Clock3 size={15} /> {formatDate(market.close_at || market.closeAt || market.expected_resolution_at)}</span>}
          <span><Activity size={15} /> {fills.length} recent fills</span>
          <span>Tick: <strong>{formatFutureTick(market)}</strong></span>
        </div>

        <MarketInfoStrip market={market} />

        <section className="chart-card">
          <div className="future-chart-topline">
            <div className="future-chart-title">
              <BarChart3 size={15} />
              <strong>Market price</strong>
              <span>Candlestick</span>
            </div>
            <div className="future-chart-periods" aria-label="Chart timeframe">
              {['1m', '5m', '1h', '1D'].map((period) => (
                <button className={chartPeriod === period ? 'active' : ''} key={period} type="button" onClick={() => setChartPeriod(period)}>{period}</button>
              ))}
              <button type="button" aria-label="Chart settings"><SlidersHorizontal size={14} /></button>
            </div>
          </div>
          <div className="future-chart-meta">
            <strong>{formatFuturePrice(market, last)}</strong>
            <span>{fills.length} recent fills</span>
            <span>Linear USDC-settled demo future</span>
          </div>
          <KlineFutureChart fills={fills} market={market} period={chartPeriod} />
        </section>

        <section className="contracts-table future-contracts">
          <button className="contract-row" type="button" onClick={() => document.querySelector('#trade-ticket')?.scrollIntoView({ behavior: 'smooth' })}>
            <div><strong>Long higher</strong><span>Payoff rises when final value is above entry.</span></div>
            <b>{formatFuturePrice(market, bestAsk || last)}</b>
            <em className="yes">Buy / Long</em>
          </button>
          <button className="contract-row" type="button" onClick={() => document.querySelector('#trade-ticket')?.scrollIntoView({ behavior: 'smooth' })}>
            <div><strong>Short lower</strong><span>Payoff rises when final value is below entry.</span></div>
            <b>{formatFuturePrice(market, bestBid || last)}</b>
            <em className="no">Sell / Short</em>
          </button>
        </section>

        <section className="lower-grid">
          <SidePanelTabs book={<OrderBook book={orderbook} market={market} />} fills={fills} market={market} account={account} />
          <RecentTrades fills={fills} market={market} />
        </section>
      </section>

      <aside className="trade-side">
        <div className="trade-ticket-column">
          <FutureTradeTicket
            key={market.ticker}
            market={market}
            bestBid={bestBid}
            bestAsk={bestAsk}
            mark={last}
            authed={authed}
            busy={busy}
            onTrade={onTrade}
          />
          <PositionSnapshot position={position} mark={last} market={market} authed={authed} />
        </div>
        <section className="position-card">
          <div className="panel-head compact"><h2>Contract spec</h2><span>Demo v1</span></div>
          <div className="position-stat-grid">
            <div><span>Range</span><strong>{formatFutureRange(market)}</strong></div>
            <div><span>Multiplier</span><strong>{formatFutureMultiplierSpec(market, multiplier)}</strong></div>
          </div>
        </section>
      </aside>
    </main>
  )
}

const centsOrDash = (price) => (price == null ? '—' : `${price}¢`)

// One outcome's quote, Kalshi style: its own bid and ask (a NO bid is 100 − the
// YES ask), with a button to buy at the ask and one to sell into the bid.
function ContractRow({ outcome, chance, quote, onPick }) {
  const title = outcome === 'NO' ? 'No' : 'Yes'
  const side = outcome === 'NO' ? 'no' : 'yes'
  const sizeAt = (qty) => (qty == null ? '' : ` × ${qty}`)
  return (
    <div className="contract-row">
      <div>
        <strong>{title}</strong>
        <span className="contract-quote">
          Bid <i className="bid">{centsOrDash(quote.bid)}{sizeAt(quote.bidQty)}</i> · Ask <i className="ask">{centsOrDash(quote.ask)}{sizeAt(quote.askQty)}</i>
        </span>
      </div>
      <b key={chance}>{chance}%</b>
      <div className="contract-actions">
        <button type="button" className={side} disabled={quote.ask == null} onClick={() => onPick(ticketPreset(outcome, 'ask', quote.ask, 'market'))}>Buy {title} {centsOrDash(quote.ask)}</button>
        <button type="button" className={`${side} sell`} disabled={quote.bid == null} onClick={() => onPick(ticketPreset(outcome, 'bid', quote.bid, 'market'))}>Sell {title} {centsOrDash(quote.bid)}</button>
      </div>
    </div>
  )
}

function chartPeriodConfig(period) {
  if (period === '1m') return { span: 1, type: 'minute' }
  if (period === '5m') return { span: 5, type: 'minute' }
  if (period === '1D') return { span: 1, type: 'day' }
  return { span: 1, type: 'hour' }
}

function KlineFutureChart({ fills, market, period }) {
  const containerRef = useRef(null)
  const chartRef = useRef(null)
  const bars = useMemo(() => buildKlineBars(fills, market, period), [fills, market, period])
  const pricePrecision = futureMeta(market).decimals
  const barsRef = useRef(bars)

  useEffect(() => {
    barsRef.current = bars
  }, [bars])

  useEffect(() => {
    const container = containerRef.current
    if (!container) return undefined

    const chart = initKlineChart(container, {
      styles: 'sarvexKlineTheme',
      timezone: 'America/New_York',
      layout: { yAxis: { position: 'right' } },
    })
    if (!chart) return undefined

    chart.setDataLoader({
      getBars: ({ callback }) => callback(barsRef.current),
    })
    chart.setSymbol({ ticker: market.ticker, pricePrecision, volumePrecision: 0 })
    chart.setPeriod(chartPeriodConfig(period))
    chart.resetData()
    chart.resize()
    chartRef.current = chart

    const resizeObserver = typeof ResizeObserver === 'undefined'
      ? null
      : new ResizeObserver(() => chart.resize())
    resizeObserver?.observe(container)

    return () => {
      resizeObserver?.disconnect()
      disposeKlineChart(chart)
      chartRef.current = null
    }
  }, [market.ticker, period, pricePrecision])

  useEffect(() => {
    const chart = chartRef.current
    if (!chart) return
    chart.setDataLoader({
      getBars: ({ callback }) => callback(barsRef.current),
    })
    chart.resetData()
  }, [bars])

  return <div className="future-chart">
    <div className="kline-chart-container" ref={containerRef} role="img" aria-label="Futures candlestick price chart" />
    {!bars.length && <div className="future-chart-empty">No trades yet</div>}
  </div>
}

function OracleDetails({ market }) {
  const source = market?.settlement_source || market?.settlementSource || 'Not published'
  const policy = market?.oracle_policy || market?.oraclePolicy || 'Not published'
  const underlying = market?.underlying || (isFutureMarket(market) ? 'Value defined by the contract' : 'Yes/No outcome defined by the contract')
  const closeAt = market?.close_at || market?.closeAt
  const resolutionAt = market?.expected_resolution_at || market?.expectedResolutionAt

  return (
    <section className="oracle-details">
      <div className="panel-head compact">
        <div className="oracle-title"><i className="pf-tag">SET</i><h2>Oracle &amp; settlement</h2></div>
        <span>{market?.catalogOnly ? 'Awaiting refdata' : 'Configured'}</span>
      </div>
      <div className="oracle-grid">
        <div className="oracle-item oracle-wide">
          <span>Underlying / observation</span>
          <strong>{underlying}</strong>
        </div>
        <div className="oracle-item">
          <span>Settlement source</span>
          <strong>{source}</strong>
        </div>
        <div className="oracle-item">
          <span>Oracle policy</span>
          <strong>{policy}</strong>
        </div>
        <div className="oracle-item">
          <span>Settlement rule</span>
          <strong>{formatSettlementRule(market?.settlement_rule || market?.settlementRule)}</strong>
        </div>
        <div className="oracle-item">
          <span>Trading closes</span>
          <strong>{formatDate(closeAt) || '—'}</strong>
        </div>
        <div className="oracle-item">
          <span>Expected resolution</span>
          <strong>{formatDate(resolutionAt) || '—'}</strong>
        </div>
      </div>
    </section>
  )
}

function useMarginPreview(ticker, action, yesPriceTicks, count, enabled, side = 'YES') {
  const [preview, setPreview] = useState(null)
  useEffect(() => {
    const token = localStorage.getItem('sarvex_token')
    if (!enabled || !token || !ticker || !count || !yesPriceTicks) {
      setPreview(null)
      return undefined
    }
    const controller = new AbortController()
    const timer = window.setTimeout(() => {
      fetch(`${API_BASE}/v1/account/margin/preview`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
        body: JSON.stringify({ ticker, side, action, price_ticks: yesPriceTicks, count }),
        signal: controller.signal,
      })
        .then((response) => (response.ok ? response.json() : null))
        .then((body) => setPreview(body))
        .catch(() => setPreview(null))
    }, 350)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [ticker, action, yesPriceTicks, count, enabled, side])
  return preview
}

function MarginPreviewLine({ preview }) {
  if (!preview || preview.eligible === false) return null
  const portfolio = Math.max(0, Number(preview.delta_micro_usdc))
  const alone = Math.max(0, Number(preview.standalone_delta_micro_usdc))
  const saved = alone - portfolio
  const pct = alone > 0 ? Math.round((saved / alone) * 100) : 0
  return (
    <div className="ticket-margin">
      <div className="ticket-summary muted"><span>Margin if traded alone</span><strong>{formatUSDC(alone)}</strong></div>
      <div className="ticket-summary"><span>Margin as portfolio</span><strong>{formatUSDC(portfolio)}</strong></div>
      {saved > 0 ? <div className="ticket-summary muted"><span>You save</span><strong className="pnl-positive">{formatUSDC(saved)}{pct > 0 ? ` (${pct}%)` : ''}</strong></div> : null}
    </div>
  )
}

function TradeTicket({ market, bestBid, bestAsk, authed, busy, onTrade, preset, outcome, onOutcomeChange: setOutcome }) {
  const [tab, setTab] = useState('buy')
  const [orderType, setOrderType] = useState('market')
  const [limitInput, setLimitInput] = useState(String(bestAsk || bestBid || 50))
  const [amount, setAmount] = useState('10')
  // A price clicked in the book or a contract row: adopt it once per click.
  const [appliedPreset, setAppliedPreset] = useState(null)
  useEffect(() => {
    if (market?.ticker) track('trade_ticket_open', { ticker: market.ticker })
  }, [market?.ticker])
  if (preset && preset.key !== appliedPreset) {
    setAppliedPreset(preset.key)
    setOutcome(preset.outcome)
    setTab(preset.tab)
    setOrderType(preset.orderType)
    if (preset.limitPrice != null) setLimitInput(String(preset.limitPrice))
  }
  const action = outcome === 'YES'
    ? (tab === 'buy' ? 'BUY' : 'SELL')
    : (tab === 'buy' ? 'SELL' : 'BUY')
  const referenceYes = action === 'BUY' ? (bestAsk || bestBid || 50) : (bestBid || bestAsk || 50)
  const referenceOutcomePrice = outcome === 'YES' ? referenceYes : 100 - referenceYes
  const limitOutcomePrice = clampBinaryPrice(Number(limitInput || referenceOutcomePrice))
  const displayedPrice = orderType === 'market' ? clampBinaryPrice(referenceOutcomePrice) : limitOutcomePrice
  const spend = Math.max(0, Number(amount || 0))
  const requestedShares = spend > 0 ? Math.floor(spend / (displayedPrice / 100)) : 0
  const maxShares = Math.max(1, Math.floor(DEMO_MAX_ORDER_CENTS / displayedPrice))
  const shares = requestedShares > 0 ? Math.max(1, Math.min(requestedShares, maxShares)) : 0
  const capped = requestedShares > maxShares
  const estimatedSpend = shares * displayedPrice / 100
  const yesTicks = outcome === 'YES' ? displayedPrice : 100 - displayedPrice
  const marginPreview = useMarginPreview(market.ticker, action, yesTicks, shares, authed)

  const updateAmount = (value) => {
    const nextAmount = Number(value || 0)
    setAmount(String(Math.min(100, Math.max(0, nextAmount))))
  }

  const suggestedLimit = (nextOutcome = outcome, nextTab = tab) => {
    const nextAction = nextOutcome === 'YES'
      ? (nextTab === 'buy' ? 'BUY' : 'SELL')
      : (nextTab === 'buy' ? 'SELL' : 'BUY')
    const yesPrice = nextAction === 'BUY' ? (bestAsk || bestBid || 50) : (bestBid || bestAsk || 50)
    return String(clampBinaryPrice(nextOutcome === 'YES' ? yesPrice : 100 - yesPrice))
  }

  const switchTab = (nextTab) => {
    setTab(nextTab)
    setLimitInput(suggestedLimit(outcome, nextTab))
  }

  const switchOutcome = (nextOutcome) => {
    setOutcome(nextOutcome)
    setLimitInput(suggestedLimit(nextOutcome, tab))
  }

  const submit = () => {
    if (!shares) return
    // Kalshi style: the outcome is the order's side and its price is in that outcome's terms. The gateway puts it on the one
    // YES book at the complement price; the No tag in the client order id lets the order list show what the user placed.
    const id = `${outcome === 'NO' ? NO_INTENT_PREFIX : 'fe-'}${Date.now()}-${Math.random().toString(16).slice(2)}`
    onTrade({
      client_order_id: id,
      ticker: market.ticker,
      ...ticketOrder({ outcome, tab, orderType, limitPrice: limitOutcomePrice }),
      count: shares,
    })
  }

  return (
    <section className="ticket" id="trade-ticket">
      <div className="ticket-market"><ContractLogo market={market} className="market-avatar small" /><span>{market.ticker}</span></div>
      <div className="ticket-tabs">
        <button className={tab === 'buy' ? 'active' : ''} type="button" onClick={() => switchTab('buy')}>Buy</button>
        <button className={tab === 'sell' ? 'active' : ''} type="button" onClick={() => switchTab('sell')}>Sell</button>
      </div>
      <div className="order-type-toggle">
        <button className={orderType === 'market' ? 'active' : ''} type="button" onClick={() => setOrderType('market')}>Market</button>
        <button className={orderType === 'limit' ? 'active' : ''} type="button" onClick={() => setOrderType('limit')}>Limit</button>
      </div>
      <div className="outcome-toggle">
        <button className={outcome === 'YES' ? 'yes active' : 'yes'} type="button" onClick={() => switchOutcome('YES')}>Yes {suggestedLimit('YES', tab)}¢</button>
        <button className={outcome === 'NO' ? 'no active' : 'no'} type="button" onClick={() => switchOutcome('NO')}>No {suggestedLimit('NO', tab)}¢</button>
      </div>
      {orderType === 'limit' ? (
        <label className="amount-input ticket-price-input">
          <span>Limit price</span>
          <input value={limitInput} onChange={(event) => setLimitInput(event.target.value.replace(/[^\d.]/g, ''))} inputMode="decimal" />
        </label>
      ) : (
        <div className="ticket-summary market-estimate"><span>Market estimate</span><strong>{displayedPrice}¢</strong></div>
      )}
      <label className="amount-input has-field">
        <span>Amount</span>
        <span className="amount-field"><input value={amount} onChange={(event) => setAmount(event.target.value.replace(/[^\d.]/g, ''))} inputMode="decimal" /></span>
      </label>
      <div className="quick-amounts">
        {[1, 5, 10, 25].map((value) => <button type="button" key={value} onClick={() => updateAmount(Number(amount || 0) + value)}>+${value}</button>)}
      </div>
      <div className="ticket-summary"><span>Est. shares</span><strong>{shares}</strong></div>
      <div className="ticket-summary muted"><span>Est. spend</span><strong>${estimatedSpend.toFixed(2)}</strong></div>
      <MarginPreviewLine preview={marginPreview} />
      {capped ? <div className="ticket-note">Demo cap applied at $100 per order.</div> : null}
      <button className="trade-btn" type="button" disabled={!authed || busy || !shares} onClick={submit}>
        {busy ? <Loader2 className="spin" size={17} /> : <CircleDollarSign size={17} />} {authed ? `${orderType === 'market' ? 'Market' : 'Limit'} trade` : 'Login to trade'}
      </button>
      <p>By trading, you agree to Sarvaex demo terms.</p>
    </section>
  )
}

function FutureTradeTicket({ market, bestBid, bestAsk, mark, authed, busy, onTrade }) {
  const componentId = useId()
  const submitSequenceRef = useRef(0)
  const [tab, setTab] = useState('buy')
  const [orderType, setOrderType] = useState('market')
  const [priceInput, setPriceInput] = useState(() => formatFutureInput(market, bestAsk || bestBid || mark))
  const [size, setSize] = useState('5')
  const parsedPrice = parseFutureInput(market, priceInput)
  const priceTicks = Number.isFinite(parsedPrice) ? parsedPrice : 0
  const marketPriceTicks = tab === 'buy' ? (bestAsk || mark || bestBid || futureFallbackTicks(market)) : (bestBid || mark || bestAsk || futureFallbackTicks(market))
  const executionTicks = orderType === 'market' ? marketSweepTicks(market, tab === 'buy' ? 'BUY' : 'SELL', bestBid, bestAsk) : priceTicks
  const contracts = Math.max(0, Math.floor(Number(size || 0)))
  const hold = computeFutureHoldMicro(market, tab, executionTicks, contracts)
  const orderIssue = futureConfigurationIssue(market)
    || (orderType === 'limit' ? futureLimitPriceIssue(market, parsedPrice) : '')
    || (!Number.isSafeInteger(contracts) || contracts <= 0 ? 'Enter a positive whole number of contracts.' : '')
    || (contracts > Number(market.max_order_size ?? market.maxOrderSize ?? Infinity) ? 'Quantity exceeds the contract order limit.' : '')
  const marginPreview = useMarginPreview(market.ticker, tab === 'buy' ? 'BUY' : 'SELL', executionTicks, contracts, authed && !orderIssue, 'LONG')
  const payoffNote = tab === 'buy'
    ? 'Long collateral is locked from the floor; final payout is based on the clamped settlement value.'
    : 'Short collateral is locked from the cap; final payout is based on the clamped settlement value.'
  const switchSide = (nextTab) => {
    setTab(nextTab)
    const nextPrice = nextTab === 'buy' ? (bestAsk || mark || bestBid) : (bestBid || mark || bestAsk)
    if (nextPrice) setPriceInput(formatFutureInput(market, nextPrice))
  }

  const submit = () => {
    if (orderIssue) return
    submitSequenceRef.current += 1
    const id = `fut-${componentId}-${submitSequenceRef.current}`
    onTrade({
      client_order_id: id,
      ticker: market.ticker,
      side: 'LONG',
      action: tab === 'buy' ? 'BUY' : 'SELL',
      order_type: orderType === 'market' ? 'MARKET' : 'LIMIT',
      price_ticks: orderType === 'market' ? 0 : priceTicks,
      count: contracts,
      tif: orderType === 'market' ? 'IOC' : 'GTC',
    })
  }

  return (
    <section className="ticket futures-ticket" id="trade-ticket">
      <div className="ticket-market"><ContractLogo market={market} className="market-avatar small" /><span>{market.ticker}</span></div>
      <div className="ticket-tabs">
        <button className={tab === 'buy' ? 'active long-tab' : 'long-tab'} type="button" onClick={() => switchSide('buy')}>Buy / Long</button>
        <button className={tab === 'sell' ? 'active short-tab' : 'short-tab'} type="button" onClick={() => switchSide('sell')}>Sell / Short</button>
      </div>
      <div className="order-type-toggle">
        <button className={orderType === 'market' ? 'active' : ''} type="button" onClick={() => setOrderType('market')}>Market</button>
        <button className={orderType === 'limit' ? 'active' : ''} type="button" onClick={() => setOrderType('limit')}>Limit</button>
      </div>
      {orderType === 'limit' ? (
        <label className="amount-input future-price-input">
          <span>Entry price{futureMeta(market).suffix ? ` (${futureMeta(market).suffix})` : ''}</span>
          <input value={priceInput} onChange={(event) => setPriceInput(event.target.value)} inputMode="decimal" />
        </label>
      ) : (
        <div className="ticket-summary market-estimate"><span>Market estimate</span><strong>{formatFuturePrice(market, marketPriceTicks)}</strong></div>
      )}
      <label className="amount-input future-size-input">
        <span>Contracts</span>
        <input value={size} onChange={(event) => { if (/^\d*$/.test(event.target.value)) setSize(event.target.value) }} inputMode="numeric" />
      </label>
      <div className="quick-amounts">
        {[1, 5, 10, 25].map((value) => <button type="button" key={value} onClick={() => setSize(String(Math.max(0, Number(size || 0)) + value))}>+{value}</button>)}
      </div>
      <div className="ticket-summary"><span>{orderType === 'market' ? 'Est. entry' : 'Entry'}</span><strong>{formatFuturePrice(market, orderType === 'market' ? marketPriceTicks : priceTicks)}</strong></div>
      <div className="ticket-summary muted"><span>{orderType === 'market' ? 'Max. collateral' : 'Required collateral'}</span><strong>{formatUSDC(hold)}</strong></div>
      <MarginPreviewLine preview={marginPreview} />
      <div className="ticket-note">{payoffNote}</div>
      {orderIssue && <div className="ticket-validation" role="alert">{orderIssue}</div>}
      <button className={tab === 'buy' ? 'trade-btn long-submit' : 'trade-btn short-submit'} type="button" disabled={!authed || busy || Boolean(orderIssue)} onClick={submit}>
        {busy ? <Loader2 className="spin" size={17} /> : <CircleDollarSign size={17} />} {authed ? `${orderType === 'market' ? 'Market' : 'Limit'} ${tab === 'buy' ? 'buy' : 'sell'} ${contracts}` : 'Login to trade'}
      </button>
      <p>Futures are demo USDC-settled contracts.</p>
    </section>
  )
}

function PositionSnapshot({ position, mark, market, authed }) {
  const qty = positionQty(position)
  const avg = positionAvgMicro(position)
  const pnl = livePnlMicro(position, mark, market)
  const scalar = isFutureMarket(market)

  return (
    <section className="position-card">
      <div className="panel-head compact"><h2>Your position</h2><span>{authed ? 'Live mark' : 'Sign in to view'}</span></div>
      {authed && position ? (
        <div className="position-stat-grid">
          <div><span>Qty</span><strong>{qty}</strong></div>
          <div><span>Avg</span><strong>{scalar ? formatFuturePrice(market, avgPriceTicks(position)) : formatUSDC(avg)}</strong></div>
          <div><span>Mark</span><strong>{scalar ? formatFuturePrice(market, mark) : `${mark || 0}¢`}</strong></div>
          <div><span>Live PnL</span><strong className={pnlClassName(pnl)}>{formatSignedUSDC(pnl)}</strong></div>
        </div>
      ) : (
        <div className="position-empty">No position in this market.</div>
      )}
    </section>
  )
}

function PortfolioPage({ balance, authed, busy, positions, orders, history, margin, marketPrices, marketByTicker, selectedUser, onDeposit, onRefresh, onExitPosition, onCancelOrder, onSelectMarket, exitingTickers = [] }) {
  const [exitTicker, setExitTicker] = useState('')
  const [workspaceView, setWorkspaceView] = useState('calendar')
  const [workspaceMetric, setWorkspaceMetric] = useState('pnl')
  const cash = balance?.cash_micro_usdc ?? balance?.cashMicroUsdc
  const held = balance?.held_micro_usdc ?? balance?.heldMicroUsdc
  const total = balance?.total_micro_usdc ?? balance?.totalMicroUsdc ?? Number(cash || 0) + Number(held || 0)
  const openPositions = positions.filter((position) => positionQty(position) !== 0)
  const realizedPnl = positions.reduce((total, position) => total + Number(position.realized_pnl_micro_usdc ?? position.realizedPnlMicroUsdc ?? 0), 0)
  const openValue = openPositions.reduce((total, position) => total + positionValueMicro(position, marketPrices[position.ticker] || 0, marketByTicker[position.ticker]), 0)
  const resolvedPositions = positions.filter((position) => Number(position.realized_pnl_micro_usdc ?? position.realizedPnlMicroUsdc ?? 0) !== 0)
  const winningPositions = resolvedPositions.filter((position) => Number(position.realized_pnl_micro_usdc ?? position.realizedPnlMicroUsdc) > 0).length
  const winRate = resolvedPositions.length ? `${Math.round((winningPositions / resolvedPositions.length) * 100)}%` : '--'

  const [now] = useState(() => Date.now())
  // One row per position, seen from the trader's own side (a negative YES quantity is a No holder).
  const positionRows = positions.map((position) => {
    const market = marketByTicker[position.ticker]
    const scalar = isFutureMarket(market)
    const qty = positionQty(position)
    const mark = marketPrices[position.ticker] || 0
    const realized = Number(position.realized_pnl_micro_usdc ?? position.realizedPnlMicroUsdc ?? 0)
    const closeSeconds = epochSeconds(market?.close_at || market?.closeAt)
    const base = { position, market, scalar, qty, mark, realized, closeSeconds, days: daysUntil(closeSeconds, now), open: qty !== 0, kind: scalar ? 'future' : 'binary' }
    if (!qty) return { ...base, valueMicro: 0, changeMicro: 0, paidMicro: 0, ifRightMicro: 0, ifWrongMicro: 0 }
    if (scalar) {
      const valueMicro = positionValueMicro(position, mark, market)
      const changeMicro = livePnlMicro(position, mark, market)
      const lower = Number(market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 0)
      const upper = Number(market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 0)
      const paidMicro = Math.max(0, valueMicro - changeMicro)
      return { ...base, valueMicro, changeMicro, paidMicro, ifRightMicro: Math.max(0, upper - lower) * Math.abs(qty) * futureTickValueMicro(market), ifWrongMicro: paidMicro }
    }
    return { ...base, ...binarySideValues({ qty, avgMicro: positionAvgMicro(position), markTicks: mark }) }
  }).filter((row) => row.open || row.realized !== 0)
  const openRows = positionRows.filter((row) => row.open)
  const totals = {
    value: openRows.reduce((sum, row) => sum + row.valueMicro, 0),
    paid: openRows.reduce((sum, row) => sum + row.paidMicro, 0),
    change: openRows.reduce((sum, row) => sum + row.changeMicro, 0),
    ifRight: openRows.reduce((sum, row) => sum + row.ifRightMicro, 0),
  }
  // Total P&L = profit already locked in (closed and settled) + the open positions' change since bought.
  const totalPnl = realizedPnl + totals.change

  return (
    <main className="portfolio-page">
      <section className="portfolio-hero">
        <h1>Portfolio</h1>
        <div className="portfolio-actions">
          <button className="secondary-btn refresh-btn" type="button" onClick={onRefresh}><RefreshCw size={16} /> Refresh</button>
          <button className="fund-btn compact" type="button" disabled={!authed || busy} onClick={onDeposit}><Gift size={16} /> Add $10k demo funds</button>
        </div>
      </section>

      <section className="portfolio-account-strip">
        <div className="portfolio-account-name"><strong>{selectedUser.label}</strong><span>Account</span></div>
        <PortfolioAccountMetric label="Portfolio" value={authed ? formatUSDC(total) : '--'} />
        <PortfolioAccountMetric label="Value now" value={authed ? formatUSDC(totals.value) : '--'} />
        <PortfolioAccountMetric label="Paid" value={authed ? formatUSDC(totals.paid) : '--'} />
        <PortfolioAccountMetric label="Change since bought" value={authed ? formatSignedUSDC(totals.change) : '--'} tone={pnlClassName(totals.change)} />
        <PortfolioAccountMetric label="Total P&L" value={authed ? formatSignedUSDC(totalPnl) : '--'} tone={pnlClassName(totalPnl)} />
        <PortfolioAccountMetric label="If every one is right" value={authed ? formatUSDC(totals.ifRight) : '--'} />
        <div className="portfolio-account-tools"><button type="button" title="Refresh portfolio" onClick={onRefresh}><RefreshCw size={15} /></button><button type="button" title="Add demo funds" onClick={onDeposit} disabled={!authed || busy}><Gift size={15} /></button></div>
      </section>

      <section className="portfolio-workspace">
        <aside className="portfolio-metrics-rail">
          <div className="workspace-title">Metrics</div>
          <div className="portfolio-winrate"><strong>{authed ? winRate : '--'}</strong><span>Win Rate</span><em>{authed ? formatSignedUSDC(totalPnl) : '--'} <small>Total PnL</small></em></div>
          <PortfolioRailMetric label="Total PnL" value={authed ? formatSignedUSDC(totalPnl) : '--'} tone={pnlClassName(totalPnl)} />
          <PortfolioRailMetric label="Realized PnL" value={authed ? formatSignedUSDC(realizedPnl) : '--'} tone={pnlClassName(realizedPnl)} />
          <PortfolioRailMetric label="Unrealized PnL" value={authed ? formatSignedUSDC(totals.change) : '--'} tone={pnlClassName(totals.change)} />
          <PortfolioRailMetric label="Open Positions" value={openPositions.length} />
          <PortfolioRailMetric label="At Risk" value={authed ? formatUSDC(held) : '--'} />
          <PortfolioRailMetric label="Open Value" value={authed ? formatUSDC(openValue) : '--'} />
          <PortfolioRailMetric label="Volume" value={orders.reduce((total, order) => total + Number(order.filled_count ?? order.filledCount ?? 0), 0)} />
        </aside>

        <section className="portfolio-calendar-panel">
          <div className="workspace-tabs">
            
            <button className={workspaceView === 'calendar' ? 'active' : ''} type="button" onClick={() => setWorkspaceView('calendar')}>Calendar</button>
            <button className={workspaceView === 'chart' ? 'active' : ''} type="button" onClick={() => setWorkspaceView('chart')}>Chart</button>
            <button className={workspaceView === 'settlements' ? 'active' : ''} type="button" onClick={() => setWorkspaceView('settlements')}>Upcoming settlements</button>
            <div className="workspace-tabs-spacer" />
            <button className={workspaceMetric === 'pnl' ? 'active' : ''} type="button" onClick={() => setWorkspaceMetric('pnl')}>PnL</button>
            <button className={workspaceMetric === 'volume' ? 'active' : ''} type="button" onClick={() => setWorkspaceMetric('volume')}>Volume</button>
          </div>
          {workspaceView === 'calendar' ? <PortfolioCalendar history={history} />
            : workspaceView === 'settlements' ? <UpcomingSettlements rows={openRows} onSelectMarket={onSelectMarket} />
            : <PortfolioPerformanceChart history={history} orders={orders} metric={workspaceMetric} />}
        </section>
      </section>

      <section className="cash-panel" aria-label="Cash">
        <div className="panel-head"><h2>Cash</h2><span>Demo funds</span></div>
        <div className="cash-grid">
          <div><span>Funds</span><strong>{authed ? formatUSDC(total) : '--'}</strong></div>
          <div><span>Paid for positions</span><strong>{authed ? formatUSDC(totals.paid) : '--'}</strong></div>
          <div><span>Held by open orders</span><strong>{authed ? formatUSDC(held) : '--'}</strong></div>
          <div className="primary"><span>Cash available</span><strong>{authed ? formatUSDC(cash) : '--'}</strong></div>
        </div>
        {authed && openRows.length > 0 && <p className="cash-note">If every position settles against you, you lose <b>{formatUSDC(totals.paid)}</b>, what they cost. If every one is right, you receive <b>{formatUSDC(totals.ifRight)}</b>.</p>}
      </section>

      <MarginPanel margin={margin} />

      <PositionsPanel rows={positionRows} authed={authed} busy={busy} exitTicker={exitTicker} setExitTicker={setExitTicker} exitingTickers={exitingTickers} onExitPosition={onExitPosition} onSelectMarket={onSelectMarket} />
      <OrdersPanel orders={orders} marketByTicker={marketByTicker} authed={authed} busy={busy} onCancelOrder={onCancelOrder} onSelectMarket={onSelectMarket} />
    </main>
  )
}

const marketName = (market, fallback) => market?.question || market?.underlying || fallback

function UpcomingSettlements({ rows, onSelectMarket }) {
  const upcoming = [...rows].filter((row) => row.closeSeconds).sort((a, b) => a.closeSeconds - b.closeSeconds)
  if (!upcoming.length) return <div className="portfolio-empty">No open positions with a settlement date.</div>
  return (
    <div className="settlements-list">
      {upcoming.map((row) => (
        <button type="button" className="settlement-item" key={row.position.ticker} onClick={() => onSelectMarket(row.position.ticker)}>
          <span><b>{marketName(row.market, row.position.ticker)}</b><small>{row.position.ticker}</small></span>
          <span className="when">{formatDate({ seconds: row.closeSeconds })}<small>{row.days != null && row.days >= 0 ? `${row.days} day${row.days === 1 ? '' : 's'}` : 'closed'}</small></span>
          <span className="amt">{formatUSDC(row.ifRightMicro)}<small>if right</small></span>
        </button>
      ))}
    </div>
  )
}

function FilterChips({ label, value, options, onChange }) {
  return (
    <div className="filter-chips">
      <span>{label}</span>
      <div role="group" aria-label={label}>
        {options.map(([id, text]) => <button key={id} type="button" className={value === id ? 'active' : ''} aria-pressed={value === id} onClick={() => onChange(id)}>{text}</button>)}
      </div>
    </div>
  )
}

function PositionsPanel({ rows, authed, busy, exitTicker, setExitTicker, exitingTickers, onExitPosition, onSelectMarket }) {
  const [kind, setKind] = useState('all')
  const [sort, setSort] = useState('soonest')
  const [closing, setClosing] = useState('all')
  const shown = sortPositionRows(filterPositionRows(rows, { kind, closing }), sort)
  const open = rows.filter((row) => row.open).length
  return (
    <section className="portfolio-panel pf-positions" aria-label="Positions">
      <div className="panel-head"><h2>Positions</h2><span>{open} open · {rows.length - open} closed</span></div>
      <div className="pf-filters">
        <FilterChips label="Show" value={kind} onChange={setKind} options={[['all', 'All'], ['binary', 'Yes/No'], ['future', 'Futures']]} />
        <label className="pf-sort"><span>Sort by</span>
          <select value={sort} onChange={(event) => setSort(event.target.value)}>
            {Object.entries(POSITION_SORTS).map(([id, text]) => <option key={id} value={id}>{text}</option>)}
          </select>
        </label>
        <span className="pf-filters-gap" />
        <FilterChips label="Closing" value={closing} onChange={setClosing} options={[['all', 'All'], ['7', '7 days'], ['30', '30 days']]} />
      </div>
      <div className="portfolio-table pf-table">
        <div className="pf-row pf-pos-row header"><span>Market</span><span>Side</span><span>Contracts</span><span>Paid each</span><span>Price now</span><span>Value now</span><span>Change</span><span>If right, you receive</span><span>If wrong, you lose</span><span>Realized</span><span>Action</span></div>
        {shown.length ? shown.map((row) => {
          const { position, market, scalar, qty, mark } = row
          const sideLabel = !row.open ? 'Closed' : scalar ? futuresPositionLabel(qty) : row.side
          const exiting = exitingTickers.includes(position.ticker)
          return (
            <Fragment key={`${position.user_id || position.userId}-${position.ticker}`}>
              <div className="pf-row pf-pos-row">
                <span className="pf-market" data-label="Market">
                  <button type="button" onClick={() => onSelectMarket(position.ticker)}>{marketName(market, position.ticker)}</button>
                  <small>{position.ticker}{row.closeSeconds && row.open ? ` · closes ${formatDate({ seconds: row.closeSeconds }).replace(/, \d{4}$/, '')}${row.days != null && row.days >= 0 ? ` · ${row.days} days` : ''}` : ''}</small>
                </span>
                <span data-label="Side"><i className={`side-pill ${!row.open ? 'closed' : String(sideLabel).toLowerCase()}`}>{sideLabel}</i></span>
                <span data-label="Contracts">{row.open ? Math.abs(qty) : '—'}</span>
                <span className="dim" data-label="Paid each">{row.open ? (scalar ? formatFuturePrice(market, avgPriceTicks(position)) : `${Math.round(row.paidEachMicro / 10000)}¢`) : '—'}</span>
                <span data-label="Price now">{row.open && mark ? (scalar ? formatFuturePrice(market, mark) : `${row.priceNowTicks}¢`) : '—'}</span>
                <span data-label="Value now">{row.open && row.valueMicro ? formatUSDC(row.valueMicro) : '—'}</span>
                <span className={row.open ? pnlClassName(row.changeMicro) : ''} data-label="Change">{row.open && mark ? formatSignedUSDC(row.changeMicro) : '—'}</span>
                <span data-label="If right">{row.open ? formatUSDC(row.ifRightMicro) : '—'}</span>
                <span data-label="If wrong">{row.open ? formatUSDC(row.ifWrongMicro) : '—'}</span>
                <span className={pnlClassName(row.realized)} data-label="Realized">{row.realized ? formatSignedUSDC(row.realized) : formatUSDC(0)}</span>
                <span data-label="Action">{row.open ? (
                  <button className="exit-position-btn" type="button" disabled={!authed || busy || exiting} onClick={() => setExitTicker(exitTicker === position.ticker ? '' : position.ticker)}>
                    {busy || exiting ? <Loader2 className="spin" size={14} /> : <LogOut size={14} />} {exiting ? 'Exiting' : 'Exit'}
                  </button>) : null}
                </span>
              </div>
              {exitTicker === position.ticker ? (
                <ExitPriceForm
                  key={position.ticker}
                  position={position}
                  market={market}
                  mark={mark}
                  busy={busy}
                  onSubmit={async (ticks, count) => { if (await onExitPosition(position, ticks, count)) setExitTicker('') }}
                  onCancel={() => setExitTicker('')}
                />
              ) : null}
            </Fragment>
          )
        }) : <div className="portfolio-empty">{rows.length ? 'No positions match these filters.' : 'No positions yet.'}</div>}
      </div>
      <p className="pf-note">Price now is the last price of your side: the chance for Yes, 100 minus it for No. A Yes/No contract pays $1.00 if its side is right. For futures, the two outcome columns are the most the position can pay and lose inside its band.</p>
    </section>
  )
}

function OrdersPanel({ orders, marketByTicker, authed, busy, onCancelOrder, onSelectMarket }) {
  const [kind, setKind] = useState('all')
  const isFuture = (order) => isFutureMarket(marketByTicker[order.ticker])
  const shown = ordersFilter(orders, kind, isFuture)
  const waiting = orders.filter((order) => activeOrderStatus(order.status)).length
  return (
    <section className="portfolio-panel pf-orders" aria-label="Orders">
      <div className="panel-head"><h2>Orders</h2><span>{waiting} waiting · {orders.length} total</span></div>
      <div className="pf-filters">
        <FilterChips label="Show" value={kind} onChange={setKind} options={[['all', 'All'], ['binary', 'Yes/No'], ['future', 'Futures']]} />
        <span className="pf-filters-gap" />
        <span className="pf-count">{shown.length} of {orders.length} orders</span>
      </div>
      <div className="portfolio-table pf-table">
        <div className="pf-row pf-ord-row header"><span>Market</span><span>Order</span><span>Limit price</span><span>Contracts</span><span>Filled</span><span>Holds</span><span>Placed</span><span>Status</span><span>Action</span></div>
        {shown.length ? shown.map((order) => {
          const market = marketByTicker[order.ticker]
          const scalar = isFutureMarket(market)
          const rawPrice = order.price_ticks || order.priceTicks || order.avg_fill_price_ticks || order.avgFillPriceTicks
          const intent = binaryIntent(order, rawPrice)
          const price = scalar ? rawPrice : intent.ticks
          const total = Number(order.count ?? 0)
          const filledRaw = Number(order.filled_count ?? order.filledCount ?? 0)
          const filled = orderStatusLabel(order.status) === 'Filled' && !filledRaw ? total : filledRaw
          const active = activeOrderStatus(order.status)
          const remaining = Math.max(0, total - filled)
          const holds = !active || !remaining ? '—' : scalar ? '—' : intent.action === 'Buy' ? formatUSDC(remaining * Number(price || 0) * 10000) : `${remaining} contracts`
          const placed = new Date(order.created_at || order.createdAt || 0)
          const orderId = String(order.order_id || order.orderId || '')
          return (
            <div className="pf-row pf-ord-row" key={orderId}>
              <span className="pf-market" data-label="Market">
                <button type="button" onClick={() => onSelectMarket(order.ticker)}>{marketName(market, order.ticker)}</button>
                <small>{orderId ? `${orderId.slice(-6).toUpperCase()} · ` : ''}{order.ticker}</small>
              </span>
              <span data-label="Order">{scalar ? futuresOrderLabel(order) : <>{intent.action} <i className={`side-pill ${String(intent.side).toLowerCase()}`}>{intent.side}</i></>}</span>
              <span data-label="Limit price">{price ? (scalar ? formatFuturePrice(market, price) : `${price}¢`) : '—'}</span>
              <span data-label="Contracts">{total || '—'}</span>
              <span className="dim" data-label="Filled">{total ? `${filled}/${total}` : '—'}</span>
              <span data-label="Holds">{holds}</span>
              <span className="dim" data-label="Placed">{Number.isNaN(placed.getTime()) || !placed.getTime() ? '—' : placed.toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}</span>
              <span className={active ? '' : 'dim'} data-label="Status">{formatPortfolioOrderStatus(order)}</span>
              <span data-label="Action">{active ? <button className="cancel-order-btn" type="button" disabled={!authed || busy} onClick={() => onCancelOrder(order)}>Cancel</button> : null}</span>
            </div>
          )
        }) : <div className="portfolio-empty">{orders.length ? 'No orders match this filter.' : 'No orders yet.'}</div>}
      </div>
    </section>
  )
}

function ExitPriceForm({ position, market, mark, busy, onSubmit, onCancel }) {
  const scalar = isFutureMarket(market)
  const qty = positionQty(position)
  const maxQty = Math.abs(qty)
  const action = qty > 0 ? 'Sell' : 'Buy'
  const meta = scalar ? futureMeta(market) : null
  const initial = mark ? (scalar ? (mark / meta.divider).toFixed(meta.decimals) : String(Math.round(mark))) : ''
  const [value, setValue] = useState(initial)
  const [count, setCount] = useState(String(maxQty))
  const [issue, setIssue] = useState('')

  const parsedCount = () => {
    const n = Number(count)
    if (!Number.isInteger(n) || n < 1 || n > maxQty) {
      setIssue(`Quantity must be a whole number from 1 to ${maxQty}.`)
      return 0
    }
    return n
  }

  const submit = (event) => {
    event.preventDefault()
    const n = parsedCount()
    if (!n) return
    let ticks
    if (scalar) {
      ticks = parseFutureInput(market, value)
      const problem = futureLimitPriceIssue(market, ticks)
      if (problem) return setIssue(problem.replace('Entry price', 'Exit price'))
    } else {
      ticks = Number(value)
      if (!Number.isInteger(ticks) || ticks < 1 || ticks > 99) return setIssue('Enter a whole-number price between 1¢ and 99¢.')
    }
    setIssue('')
    onSubmit(ticks, n)
  }

  const exitAtMarket = () => {
    const n = parsedCount()
    if (n) onSubmit(0, n)
  }

  return (
    <form className="exit-price-form" onSubmit={submit}>
      <label>
        <span>{action}</span>
        <input
          className="exit-qty-input"
          type="text"
          inputMode="numeric"
          value={count}
          aria-label="Exit quantity"
          onChange={(event) => { setCount(event.target.value); setIssue('') }}
        />
        <span>of {maxQty} {position.ticker} at</span>
        <input
          type="text"
          inputMode="decimal"
          value={value}
          autoFocus
          aria-label="Exit price"
          placeholder={scalar ? `Price (${meta.prefix || ''}${meta.suffix || ''})` : 'Price (¢)'}
          onChange={(event) => { setValue(event.target.value); setIssue('') }}
        />
        {!scalar && <em>¢</em>}
      </label>
      <button className="exit-place-btn" type="submit" disabled={busy || !value.trim()}>Place exit order</button>
      <button className="exit-market-btn" type="button" disabled={busy} onClick={exitAtMarket}>Exit at market</button>
      <button className="exit-close-btn" type="button" onClick={onCancel}>Close</button>
      {issue ? <p className="exit-price-issue" role="alert">{issue}</p> : null}
    </form>
  )
}

function MarginPage({ margin, authed }) {
  const events = (margin?.events || []).filter((event) => Number(event.margin_micro_usdc) > 0 || Number(event.standalone_micro_usdc) > 0 || event.tickers?.length > 0)
  const shadow = String(margin?.mode || '').toUpperCase() === 'SHADOW'
  const totalStandalone = Number(margin?.total_standalone_micro_usdc || 0)
  const savedPct = totalStandalone > 0 ? Math.round((Number(margin?.savings_micro_usdc || 0) / totalStandalone) * 100) : 0
  return (
    <main className="margin-page">
      <header className="margin-page-head">
        <h1>Cross margin</h1>
        <p>Positions and orders in the same event hedge each other. You lock only the worst case across all outcomes, not the sum of each trade.</p>
        {shadow ? <span className="margin-badge">Preview · not applied yet</span> : null}
      </header>
      {!authed ? <p className="margin-note">Log in to see your margin.</p> : !margin || !events.length ? (
        <p className="margin-note">No open positions or orders yet. Margin appears here once you trade.</p>
      ) : (
        <>
          <div className="margin-summary">
            <div><span>Portfolio margin</span><strong>{formatUSDC(margin.total_margin_micro_usdc)}</strong></div>
            <div><span>If each trade were separate</span><strong>{formatUSDC(margin.total_standalone_micro_usdc)}</strong></div>
            <div><span>Total saved</span><strong className="pnl-positive">{formatUSDC(margin.savings_micro_usdc)}{savedPct > 0 ? ` (${savedPct}%)` : ''}</strong></div>
          </div>
          <div className="margin-cards">
            {events.map((event) => {
              const cross = Number(event.margin_micro_usdc)
              const separate = Number(event.standalone_micro_usdc)
              const saved = separate - cross
              const pct = separate > 0 ? Math.round((saved / separate) * 100) : 0
              return (
                <section className="margin-card" key={event.event_ticker}>
                  <div className="panel-head"><h2>{event.event_ticker}</h2><span>{event.eligible === false ? 'Separate margin' : 'Cross margin'}</span></div>
                  <div className="margin-bar" aria-hidden="true"><i style={{ width: `${separate > 0 ? Math.max(4, Math.round((cross / separate) * 100)) : 100}%` }} /></div>
                  <div className="margin-card-numbers">
                    <div><span>Portfolio margin</span><strong>{formatUSDC(cross)}</strong></div>
                    <div><span>If separate</span><strong>{formatUSDC(separate)}</strong></div>
                    <div><span>Saved</span><strong className={saved > 0 ? 'pnl-positive' : ''}>{formatUSDC(saved)}{pct > 0 ? ` (${pct}%)` : ''}</strong></div>
                  </div>
                  {cross === 0 && separate === 0 ? <p className="margin-note">Nothing extra is locked here. Long positions are already paid for by the premium, so the worst case is the amount you paid.</p> : null}
                  <p className="margin-note">Positions {formatUSDC(event.position_requirement_micro_usdc)} · Open orders {formatUSDC(event.order_margin_micro_usdc)}{event.worst_outcome ? ` · Worst case at ${event.worst_outcome}` : ''}</p>
                  {event.tickers?.length ? <p className="margin-note">{event.tickers.join(' · ')}</p> : null}
                  {event.eligible === false ? <p className="margin-note">Not eligible for cross margin yet{event.ineligible_reason ? `: ${event.ineligible_reason}` : ''}.</p> : null}
                </section>
              )
            })}
          </div>
        </>
      )}
    </main>
  )
}

function MarginPanel({ margin }) {
  const events = (margin?.events || []).filter((event) => Number(event.margin_micro_usdc) > 0 || Number(event.standalone_micro_usdc) > 0 || event.tickers?.length > 0)
  if (!margin || !events.length) return null
  const shadow = String(margin.mode || '').toUpperCase() === 'SHADOW'
  return (
    <section className="margin-panel" aria-label="Cross margin">
      <div className="panel-head">
        <h2>Margin</h2>
        <span>{shadow ? 'Preview · not applied yet' : 'Cross margin'}</span>
      </div>
      <div className="margin-summary">
        <div><span>Portfolio margin</span><strong>{formatUSDC(margin.total_margin_micro_usdc)}</strong></div>
        <div><span>If each trade were separate</span><strong>{formatUSDC(margin.total_standalone_micro_usdc)}</strong></div>
        <div><span>Total saved</span><strong className="pnl-positive">{formatUSDC(margin.savings_micro_usdc)}{Number(margin.total_standalone_micro_usdc) > 0 && Number(margin.savings_micro_usdc) > 0 ? ` (${Math.round((Number(margin.savings_micro_usdc) / Number(margin.total_standalone_micro_usdc)) * 100)}%)` : ''}</strong></div>
      </div>
      <div className="portfolio-table">
        <div className="portfolio-row margin-row header"><span>Event</span><span>Portfolio</span><span>If separate</span><span>Saved</span><span>Worst case at</span></div>
        {events.map((event) => {
          const saved = Number(event.standalone_micro_usdc) - Number(event.margin_micro_usdc)
          return (
            <div className="portfolio-row margin-row" key={event.event_ticker}>
              <span data-label="Event" title={event.ineligible_reason || ''}>{event.event_ticker}{event.eligible === false ? ' *' : ''}</span>
              <span data-label="Portfolio">{formatUSDC(event.margin_micro_usdc)}</span>
              <span data-label="If separate">{formatUSDC(event.standalone_micro_usdc)}</span>
              <span className={saved > 0 ? 'pnl-positive' : ''} data-label="Saved">{formatUSDC(saved)}</span>
              <span data-label="Worst case at">{event.worst_outcome || '--'}</span>
            </div>
          )
        })}
      </div>
      {events.some((event) => event.eligible === false) ? <p className="margin-note">* Not eligible for cross margin yet; shown at separate margin.</p> : null}
    </section>
  )
}

function PortfolioAccountMetric({ label, value, tone = '' }) {
  return <div className="portfolio-account-metric"><span>{label}</span><strong className={tone}>{value}</strong></div>
}

function PortfolioRailMetric({ label, value, tone = '' }) {
  return <div className="portfolio-rail-metric"><span>{label}</span><strong className={tone}>{value}</strong></div>
}

function PortfolioCalendar({ history }) {
  const today = new Date()
  const monthStart = new Date(today.getFullYear(), today.getMonth(), 1)
  const daysInMonth = new Date(today.getFullYear(), today.getMonth() + 1, 0).getDate()
  const offset = (monthStart.getDay() + 6) % 7
  const cells = Array.from({ length: offset + daysInMonth }, (_, index) => index < offset ? null : index - offset + 1)
  while (cells.length % 7) cells.push(null)
  const activityByDay = history.reduce((activity, entry) => {
    if (!String(entry.account_code || '').endsWith(':CASH')) return activity
    const date = new Date(entry.posted_at || 0)
    if (Number.isNaN(date.getTime()) || date.getFullYear() !== today.getFullYear() || date.getMonth() !== today.getMonth()) return activity
    const day = date.getDate()
    const amount = Number(entry.amount_micro_usdc || 0) * (entry.direction === 'CR' ? 1 : -1)
    activity[day] = (activity[day] || 0) + amount
    return activity
  }, {})
  return (
    <div className="portfolio-calendar">
      <div className="calendar-toolbar"><button type="button">‹</button><strong>{today.toLocaleDateString(undefined, { month: 'short', year: 'numeric' })}</strong><button type="button">›</button><span>All⌄</span></div>
      <div className="calendar-weekdays">{['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].map((day) => <span key={day}>{day}</span>)}</div>
      <div className="calendar-grid">{cells.map((day, index) => <div className={day === today.getDate() ? 'calendar-day today' : 'calendar-day'} key={`${day || 'empty'}-${index}`}>{day && <><span>{day}</span>{activityByDay[day] !== undefined && <small className={activityByDay[day] >= 0 ? 'activity-positive' : 'activity-negative'}>{formatSignedUSDC(activityByDay[day])}</small>}</>}</div>)}</div>
      <div className="calendar-legend"><span><i className="loss" /> Outflow</span><span><i className="profit" /> Inflow</span><span><i className="best" /> Activity</span></div>
    </div>
  )
}

function PortfolioPerformanceChart({ history, orders, metric }) {
  const points = buildPortfolioCurve(history, orders, metric)
  const width = 760
  const height = 260
  const padding = { top: 20, right: 18, bottom: 30, left: 52 }
  const plotWidth = width - padding.left - padding.right
  const plotHeight = height - padding.top - padding.bottom
  const values = points.map((point) => point.value)
  const minValue = Math.min(0, ...values)
  const maxValue = Math.max(0, ...values)
  const range = Math.max(1, maxValue - minValue)
  const xFor = (index) => padding.left + (index / Math.max(1, points.length - 1)) * plotWidth
  const yFor = (value) => padding.top + ((maxValue - value) / range) * plotHeight
  const coordinates = points.map((point, index) => ({ ...point, x: xFor(index), y: yFor(point.value) }))
  const line = coordinates.map((point, index) => `${index === 0 ? 'M' : 'L'} ${point.x.toFixed(2)} ${point.y.toFixed(2)}`).join(' ')
  const area = `${line} L ${coordinates.at(-1).x.toFixed(2)} ${(padding.top + plotHeight).toFixed(2)} L ${coordinates[0].x.toFixed(2)} ${(padding.top + plotHeight).toFixed(2)} Z`
  const zeroY = yFor(0)
  const latest = coordinates.at(-1)
  const labels = [coordinates[0], coordinates[Math.floor((coordinates.length - 1) / 2)], latest]
  const formatValue = (value) => metric === 'volume' ? value.toLocaleString() : formatSignedUSDC(value)

  return (
    <div className="portfolio-performance-chart">
      <div className="performance-chart-summary">
        <div><span>{metric === 'volume' ? 'Filled contracts' : 'Account curve'}</span><strong className={metric === 'pnl' ? pnlClassName(latest.value) : ''}>{formatValue(latest.value)}</strong></div>
        <span>{points.length > 1 ? `${points[0].label} - ${latest.label}` : 'No account activity yet'}</span>
      </div>
      <svg className="portfolio-curve" viewBox={`0 0 ${width} ${height}`} role="img" aria-label={metric === 'volume' ? 'Portfolio filled volume curve' : 'Portfolio account activity curve'}>
        <defs>
          <linearGradient id="portfolio-curve-fill" x1="0" x2="0" y1="0" y2="1">
            <stop offset="0%" stopColor="#3fd0c2" stopOpacity="0.28" />
            <stop offset="100%" stopColor="#3fd0c2" stopOpacity="0" />
          </linearGradient>
        </defs>
        {[0, 0.5, 1].map((ratio) => {
          const y = padding.top + plotHeight * ratio
          const value = maxValue - range * ratio
          return <g key={ratio}><line className="portfolio-chart-gridline" x1={padding.left} x2={width - padding.right} y1={y} y2={y} /><text className="portfolio-chart-axis" x={padding.left - 8} y={y + 4} textAnchor="end">{formatValue(value)}</text></g>
        })}
        <line className="portfolio-chart-zero" x1={padding.left} x2={width - padding.right} y1={zeroY} y2={zeroY} />
        <path className="portfolio-curve-area" d={area} />
        <path className="portfolio-curve-line" d={line} />
        <circle className="portfolio-curve-point" cx={latest.x} cy={latest.y} r="4" />
        {labels.map((point, index) => <text className="portfolio-chart-label" key={`${point.label}-${index}`} x={point.x} y={height - 8} textAnchor={index === 0 ? 'start' : index === labels.length - 1 ? 'end' : 'middle'}>{point.label}</text>)}
      </svg>
    </div>
  )
}

function buildPortfolioCurve(history, orders, metric) {
  const rawEntries = metric === 'volume'
    ? (orders || []).filter((order) => Number(order.filled_count ?? order.filledCount ?? 0) > 0).map((order) => ({
      date: new Date(order.updated_at || order.updatedAt || order.created_at || order.createdAt || 0),
      amount: Number(order.filled_count ?? order.filledCount ?? 0),
    }))
    : (history || []).filter((entry) => String(entry.account_code || '').endsWith(':CASH')).map((entry) => ({
      date: new Date(entry.posted_at || 0),
      amount: Number(entry.amount_micro_usdc || 0) * (entry.direction === 'CR' ? 1 : -1),
    }))
  const entries = rawEntries
    .filter((entry) => !Number.isNaN(entry.date.getTime()))
    .sort((left, right) => left.date - right.date)

  if (!entries.length) return [{ label: 'Now', value: 0 }]

  const byDay = new Map()
  entries.forEach((entry) => {
    const key = entry.date.toISOString().slice(0, 10)
    const current = byDay.get(key) || { amount: 0 }
    current.amount += entry.amount
    byDay.set(key, current)
  })

  let cumulative = 0
  return [...byDay.entries()].map(([key, value]) => {
    cumulative += value.amount
    return {
      label: new Date(`${key}T00:00:00Z`).toLocaleDateString(undefined, { month: 'short', day: 'numeric' }),
      value: cumulative,
    }
  })
}

function formatPortfolioOrderStatus(order) {
  const label = orderStatusLabel(order?.status)
  if (label !== 'Partial') return label

  const filled = Number(order?.filled_count ?? order?.filledCount ?? 0)
  const total = Number(order?.count ?? 0)
  return total > 0 ? `Partial (${filled}/${total} filled)` : label
}

const BOOK_VIEWS = [['YES', 'Yes'], ['NO', 'No']]

function OrderBook({ book, market, onPick, outcome = 'YES', onOutcomeChange }) {
  const scalar = isFutureMarket(market)
  if (scalar) {
    return (
      <section className="book-card">
        <h3>Order book</h3>
        <BookLadder asks={[...(book?.asks || [])].reverse()} bids={book?.bids || []} spreadLabel={formatFutureTickDiff(market, spread(book))} market={market} />
      </section>
    )
  }
  // One book underneath, kept in YES prices. It is shown for the outcome the
  // ticket is on: Yes shows the Yes book, No shows the No book.
  const pickLevel = (next) => (onPick ? (type, price) => onPick(ticketPreset(next, type, price)) : undefined)
  const one = outcomeBook(book, outcome)
  return (
    <section className="book-card">
      <h3>
        Order book
        <span className="book-outcome-toggle" role="group" aria-label="Show the book for">
          {BOOK_VIEWS.map(([key, label]) => (
            <button key={key} type="button" className={`${key.toLowerCase()}${outcome === key ? ' active' : ''}`} aria-pressed={outcome === key} onClick={() => onOutcomeChange?.(key)}>{label}</button>
          ))}
        </span>
      </h3>
      <BookLadder asks={[...one.asks].reverse()} bids={one.bids} spreadLabel={`${spread(one)}¢`} market={market} onPick={pickLevel(outcome)} />
    </section>
  )
}

// Side-by-side book: bids on the left, asks on the right, best price on the top row of each side.
function MirrorBook({ asks, bids, spreadLabel, market, onPick }) {
  const tick = (l) => Number(l.price_ticks ?? l.priceTicks)
  const qtyOf = (l) => Number(l.total_qty ?? l.totalQty)
  const bidLevels = bids.filter(Boolean)
  const askLevels = asks.filter(Boolean).slice().reverse()
  const running = (levels) => { let sum = 0; return levels.map((l) => (sum += qtyOf(l))) }
  const bidTotals = running(bidLevels)
  const askTotals = running(askLevels)
  const maxTotal = Math.max(1, bidTotals.at(-1) || 0, askTotals.at(-1) || 0)
  const bestAsk = askLevels.length ? Math.min(...askLevels.map(tick)) : NaN
  const bestBid = bidLevels.length ? Math.max(...bidLevels.map(tick)) : NaN
  const mid = !isFutureMarket(market) && Number.isFinite(bestAsk) && Number.isFinite(bestBid) ? (bestAsk + bestBid) / 2 : null
  const fmt = (l) => (isFutureMarket(market) ? formatFuturePrice(market, tick(l)) : `${tick(l)}¢`)
  const cell = (level, type, total) => {
    if (!level) return <div className={`mirror-cell ${type}`} aria-hidden="true" />
    const body = type === 'bid'
      ? <><i style={{ width: `${(total / maxTotal) * 100}%` }} /><span className="tot">{total.toLocaleString()}</span><span>{qtyOf(level).toLocaleString()}</span><span className="px">{fmt(level)}</span></>
      : <><i style={{ width: `${(total / maxTotal) * 100}%` }} /><span className="px">{fmt(level)}</span><span>{qtyOf(level).toLocaleString()}</span><span className="tot">{total.toLocaleString()}</span></>
    if (!onPick) return <div className={`mirror-cell ${type}`}>{body}</div>
    const label = `${type === 'ask' ? 'Buy' : 'Sell'} at ${fmt(level)}`
    return <button type="button" className={`mirror-cell ${type}`} title={label} aria-label={label} onClick={() => onPick(type, tick(level))}>{body}</button>
  }
  const rows = Math.max(bidLevels.length, askLevels.length)
  return (
    <>
      <div className="mirror-head">
        <div><span>Total</span><span>Qty</span><span>Bid</span></div>
        <div><span>Ask</span><span>Qty</span><span>Total</span></div>
      </div>
      <div className="book-mirror">
        {rows === 0 && <div className="strike-book-wait">No orders in this book yet</div>}
        {Array.from({ length: rows }, (_, i) => (
          <div className="mirror-row" key={i}>{cell(bidLevels[i], 'bid', bidTotals[i])}{cell(askLevels[i], 'ask', askTotals[i])}</div>
        ))}
      </div>
      <div className="spread-row"><span>Spread <b>{spreadLabel}</b></span>{mid != null && <span>Mid <b>{Number.isInteger(mid) ? mid : mid.toFixed(1)}¢</b></span>}</div>
    </>
  )
}

function BookLadder({ asks, bids, spreadLabel, market, compact = false, onPick, mirrored = true }) {
  if (mirrored) return <MirrorBook asks={asks} bids={bids} spreadLabel={spreadLabel} market={market} onPick={onPick} />
  const tick = (l) => Number(l.price_ticks ?? l.priceTicks)
  const qtyOf = (l) => Number(l.total_qty ?? l.totalQty)
  const levels = [...asks, ...bids].filter(Boolean)
  // Depth bars are relative to the biggest level on screen.
  const maxQty = Math.max(1, ...levels.map(qtyOf))
  const bestAsk = Math.min(...asks.filter(Boolean).map(tick))
  const bestBid = Math.max(...bids.filter(Boolean).map(tick))
  const mid = !isFutureMarket(market) && Number.isFinite(bestAsk) && Number.isFinite(bestBid) ? (bestAsk + bestBid) / 2 : null
  return (
    <>
      <BookHeader compact={compact} />
      {asks.map((level, index) => <BookRow key={level ? bookRowKey(level, 'ask') : `pad-ask-${index}`} level={level} type="ask" market={market} compact={compact} onPick={onPick} maxQty={maxQty} />)}
      <div className="spread-row"><span>Spread <b>{spreadLabel}</b></span>{mid != null && <span>Mid <b>{Number.isInteger(mid) ? mid : mid.toFixed(1)}¢</b></span>}</div>
      {bids.map((level, index) => <BookRow key={level ? bookRowKey(level, 'bid') : `pad-bid-${index}`} level={level} type="bid" market={market} compact={compact} onPick={onPick} maxQty={maxQty} />)}
    </>
  )
}

function BookHeader({ compact = false }) {
  return <div className="book-header"><span>Price</span><span>{compact ? 'Qty' : 'Quantity'}</span>{compact ? null : <span>Orders</span>}</div>
}

function BookRow({ level, type, market, compact = false, onPick, maxQty }) {
  if (!level) return <div className="book-row pad" aria-hidden="true" />
  const price = level.price_ticks ?? level.priceTicks
  const qty = level.total_qty ?? level.totalQty
  const count = level.order_count ?? level.orderCount
  const width = maxQty ? Math.min(100, Math.max(6, (Number(qty) / maxQty) * 100)) : Math.min(100, Math.max(8, Number(qty) / 3))
  const cells = (
    <>
      <span>{isFutureMarket(market) ? formatFuturePrice(market, price) : `${price}¢`}</span><span>{qty}</span>{compact ? null : <span>{count}</span>}<i style={{ width: `${width}%` }} />
    </>
  )
  if (!onPick) return <div className={`book-row ${type}`}>{cells}</div>
  const label = `${type === 'ask' ? 'Buy' : 'Sell'} at ${price}¢`
  return <button type="button" className={`book-row ${type}`} title={label} aria-label={label} onClick={() => onPick(type, Number(price))}>{cells}</button>
}

function RecentTrades({ fills, market }) {
  const latest = [...fills].sort((a, b) => Number(b.global_seq || b.globalSeq || b.seq || 0) - Number(a.global_seq || a.globalSeq || a.seq || 0)).slice(0, 12)
  const scalar = isFutureMarket(market)
  return (
    <section className="trades-card">
      <h3><i className="pf-tag">TR</i>Recent trades</h3>
      {latest.length ? latest.map((fill) => (
        <div className="trade-line" key={fill.fill_id || fill.fillId || `${fill.global_seq || fill.globalSeq}-${fill.price_ticks || fill.priceTicks}-${fill.count}`}>
          <span>{scalar ? futuresFillLabel(fill) : `${fill.taker_action === 1 || fill.takerAction === 1 ? 'Buy' : 'Sell'} Yes`}</span>
          <strong>{scalar ? formatFuturePrice(market, fill.price_ticks ?? fill.priceTicks) : `${fill.price_ticks ?? fill.priceTicks}¢`}</strong>
          <em>{fill.count} ct</em>
        </div>
      )) : <div className="empty-state">Run the demo simulator to create trades.</div>}
    </section>
  )
}

function ContractLogo({ market, className }) {
  const [failed, setFailed] = useState(false)
  return (
    <span className={`${className} has-logo${failed ? ' logo-fallback' : ''}`}>
      {failed
        ? avatarText(market)
        : <img src={`/SarvaeX_contract_logos/logos/${encodeURIComponent(market.ticker)}.svg`} alt="" loading="lazy" onError={() => setFailed(true)} />}
    </span>
  )
}

function avatarText(market) {
  return (market.series_ticker || market.seriesTicker || market.ticker || 'SX').split('-').map((part) => part[0]).join('').slice(0, 2)
}

function catalogMarket(contract) {
  const future = contract.leg === 'Futures'
  return {
    ticker: contract.ticker,
    kind: future ? SCALAR_KIND : 1,
    question: future ? '' : DEMO_CONTRACT_ASSUMPTIONS[contract.ticker] || contract.title,
    underlying: future ? contract.title : '',
    category: contract.category,
    subcategory: contract.subcategory,
    region: contract.region,
    section: contract.section,
    pair_id: contract.pairId,
    launch_priority: contract.priority,
    catalogOnly: true,
  }
}

function resolveDemoContractQuestion(market) {
  const assumedQuestion = DEMO_CONTRACT_ASSUMPTIONS[market?.ticker]
  if (!assumedQuestion) return market

  const question = String(market?.question || '')
  return /<K>|<candidate>/i.test(question) || !question
    ? { ...market, question: assumedQuestion }
    : market
}

function cardMarketTitle(market) {
  const title = market?.question || market?.underlying || market?.ticker || 'Untitled market'
  return String(title).replace(/\s*\([^)]*\)/g, '').replace(/\s{2,}/g, ' ').trim()
}

function contractSection(market) {
  const category = String(market?.category || workbookMetadata(market).category || '').trim()
  const normalized = category.toLowerCase()
  const identity = `${market?.ticker || ''} ${market?.question || ''} ${market?.underlying || ''}`.toLowerCase()
  if (normalized.startsWith('economics')) return 'Economics'
  if (normalized.startsWith('finance') || normalized.startsWith('fx') || normalized.startsWith('local equities')) return 'Finance'
  if (normalized.startsWith('crypto') || /\b(crypto|bitcoin|btc|ethereum|eth)\b/.test(identity)) return 'Crypto'
  if (normalized.startsWith('commodities') || normalized.startsWith('energy')) return 'Commodities'
  if (normalized.startsWith('elections')) return 'Elections'
  if (normalized.startsWith('climate')) return 'Climate'
  if (normalized.startsWith('geopolitics')) return 'Geopolitics / Shipping'
  return category || 'Other'
}

function binaryCardCategory(market) {
  const section = contractSection(market)
  return ['Economics', 'Finance', 'Crypto', 'Commodities', 'Climate', 'Geopolitics / Shipping'].includes(section)
    ? section
    : 'Other'
}

function isSportsMarket(market) {
  return String(market?.category || workbookMetadata(market).category || '').startsWith('Sports')
}

function workbookMetadata(market) {
  const rule = market?.settlement_rule || market?.settlementRule || {}
  return {
    category: rule.category || '',
    subcategory: rule.subcategory || '',
    region: rule.region || '',
    pair_id: rule.pair_id || '',
    launch_priority: rule.priority || '',
  }
}

function marketMatchesSearch(market, query) {
  const needle = String(query || '').trim().toLowerCase()
  if (!needle) return true
  return [
    market?.ticker,
    market?.question,
    market?.underlying,
    market?.category,
    market?.subcategory,
    market?.region,
  ].some((value) => String(value || '').toLowerCase().includes(needle))
}

function impliedPrice(market, fills) {
  const fill = [...fills]
    .filter((item) => item.ticker === market.ticker)
    .sort((a, b) => Number(b.global_seq || b.globalSeq || b.seq || 0) - Number(a.global_seq || a.globalSeq || a.seq || 0))[0]
  return Number(fill?.price_ticks || fill?.priceTicks || (isFutureMarket(market) ? futureFallbackTicks(market) : 50))
}

function isFutureMarket(market) {
  return Number(market?.kind || 0) === SCALAR_KIND
}

function formatFuturePrice(market, ticks) {
  const meta = futureMeta(market)
  const raw = Number(ticks || 0)
  const value = raw / meta.divider
  if (meta.compactThousands && Math.abs(value) >= 1000) {
    return `${meta.prefix || ''}${(value / 1000).toLocaleString(undefined, { maximumFractionDigits: 1 })}K${meta.suffix || ''}`
  }
  return `${meta.prefix || ''}${value.toLocaleString(undefined, {
    minimumFractionDigits: meta.decimals,
    maximumFractionDigits: meta.decimals,
  })}${meta.suffix || ''}`
}

function formatFutureInput(market, ticks) {
  const meta = futureMeta(market)
  const value = Number(ticks || futureFallbackTicks(market)) / meta.divider
  return value.toFixed(meta.decimals)
}

function formatFutureRange(market) {
  const min = Number(market?.min_price_ticks ?? market?.minPriceTicks ?? market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 0)
  const max = Number(market?.max_price_ticks ?? market?.maxPriceTicks ?? market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 0)
  if (!min || !max) return 'Demo range'
  return `${formatFuturePrice(market, min)} - ${formatFuturePrice(market, max)}`
}

function formatFutureTick(market) {
  return formatFutureTickDiff(market, Number(market?.tick_size ?? market?.tickSize ?? 1))
}

function formatFutureTickDiff(market, ticks) {
  const meta = futureMeta(market)
  const raw = Number(ticks ?? 0)
  if (!Number.isFinite(raw)) return '--' // empty book: spread() returns '--'
  const value = raw / meta.divider
  return `${value.toLocaleString(undefined, { maximumFractionDigits: meta.decimals })}${meta.suffix || ''}`
}

function formatFutureMultiplierSpec(market, multiplierMicro) {
  const meta = futureMeta(market)
  const tick = Number(market?.tick_size ?? market?.tickSize ?? 1)
  const multiplier = Number((market?.multiplier_micro_per_display_unit ?? market?.multiplierMicroPerDisplayUnit ?? multiplierMicro) || 0)
  const tickValue = futureTickValueMicro(market)
  if (!multiplier || !tickValue) return 'Contract multiplier unavailable'

  const perTick = formatUSDC(tickValue * tick)
  const tickLabel = formatFutureTickDiff(market, tick)
  if (meta.suffix === '%' && meta.divider) {
    const onePointPayout = formatUSDC(multiplier * meta.divider)
    return `${perTick} / ${tickLabel} tick · ${onePointPayout} / 1.00% move`
  }
  return `${perTick} / ${tickLabel} tick`
}

function futureFallbackTicks(market) {
  const min = Number(market?.min_price_ticks ?? market?.minPriceTicks ?? market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 0)
  const max = Number(market?.max_price_ticks ?? market?.maxPriceTicks ?? market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 0)
  if (min && max) return Math.round((min + max) / 2)
  return 50
}

function clampFutureTicks(market, value) {
  const min = Number(market?.min_price_ticks ?? market?.minPriceTicks ?? market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 1)
  const max = Number(market?.max_price_ticks ?? market?.maxPriceTicks ?? market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 99)
  const tick = Number(market?.tick_size ?? market?.tickSize ?? 1)
  const rounded = Math.round(Number(value || 0) / tick) * tick
  return Math.max(min, Math.min(max, rounded))
}

function marketSweepTicks(market, action, bestBid = 0, bestAsk = 0) {
  const min = Number(market?.min_price_ticks ?? market?.minPriceTicks ?? market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 1)
  const max = Number(market?.max_price_ticks ?? market?.maxPriceTicks ?? market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 99)
  const tick = Number(market?.tick_size ?? market?.tickSize ?? 1)
  const width = Math.max(tick, max - min)
  const protection = Math.max(tick, Math.ceil(width / 20 / tick) * tick)
  const reference = action === 'SELL' ? Number(bestBid) : Number(bestAsk)
  if (!reference) return action === 'SELL' ? min : max
  const raw = action === 'SELL' ? reference - protection : reference + protection
  const aligned = action === 'SELL' ? Math.floor(raw / tick) * tick : Math.ceil(raw / tick) * tick
  return Math.max(min, Math.min(max, aligned))
}

function clampBinaryPrice(value) {
  return Math.max(1, Math.min(99, Math.round(Number(value || 50))))
}

function midpoint(bid, ask) {
  return bid && ask ? Math.round((bid + ask) / 2) : 0
}

function computeFutureHoldMicro(market, tab, priceTicks, count) {
  const lower = Number(market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? market?.min_price_ticks ?? market?.minPriceTicks ?? 0)
  const upper = Number(market?.upper_bound_ticks ?? market?.upperBoundTicks ?? market?.max_price_ticks ?? market?.maxPriceTicks ?? 0)
  const multiplier = futureTickValueMicro(market)
  const riskTicks = tab === 'sell' ? Math.max(0, upper - priceTicks) : Math.max(0, priceTicks - lower)
  return riskTicks * Math.max(0, Number(count || 0)) * multiplier
}

function futureTickValueMicro(market) {
  const explicit = Number(market?.tick_value_micro ?? market?.tickValueMicro ?? 0)
  if (explicit > 0) return explicit
  const display = Number(market?.multiplier_micro_per_display_unit ?? market?.multiplierMicroPerDisplayUnit ?? 0)
  const divider = Number(market?.divider ?? futureMeta(market).divider ?? 0)
  if (display > 0 && divider > 0 && display % divider === 0) return display / divider
  return Number(market?.multiplier_micro_usdc ?? market?.multiplierMicroUsdc ?? 0)
}

function avgPriceTicks(position) {
  return Math.round(positionAvgMicro(position) / 10000)
}

function futuresPositionLabel(qty) {
  if (qty > 0) return `LONG ${qty}`
  if (qty < 0) return `SHORT ${Math.abs(qty)}`
  return 'Flat'
}

function futuresOrderLabel(order) {
  return (order.action === 2 || order.action === 'SELL') ? 'Sell / Short' : 'Buy / Long'
}

function futuresFillLabel(fill) {
  return (fill.taker_action === 2 || fill.takerAction === 2 || fill.taker_action === 'SELL' || fill.takerAction === 'SELL') ? 'Sell / Short' : 'Buy / Long'
}

// The matching engine has one YES book, so a "Buy No" is stored as "Sell Yes" at 100 - price. The ticket tags No-intent orders in
// the client order id; this turns a stored order back into what the user actually placed.
const NO_INTENT_PREFIX = 'fe-no-'

function binaryIntent(order, ticks) {
  const side = order?.side
  const isYes = side === 1 || side === 'YES' || side === undefined
  const noIntent = isYes && String(order?.client_order_id || order?.clientOrderId || '').startsWith(NO_INTENT_PREFIX)
  const sell = order?.action === 2 || order?.action === 'SELL'
  if (!noIntent) return { side: orderSideLabel(side), action: sell ? 'Sell' : 'Buy', ticks }
  return { side: 'No', action: sell ? 'Buy' : 'Sell', ticks: ticks ? 100 - Number(ticks) : ticks }
}

function orderSideLabel(value) {
  if (value === 1 || value === 'YES') return 'Yes'
  if (value === 2 || value === 'NO') return 'No'
  if (value === 3 || value === 'LONG') return 'Long'
  if (value === 4 || value === 'SHORT') return 'Short'
  return 'Yes'
}

function orderStatusLabel(value) {
  const labels = {
    1: 'Pending',
    2: 'Open',
    3: 'Partial',
    4: 'Filled',
    5: 'Cancelled',
    6: 'Rejected',
    7: 'Expired',
    PENDING: 'Pending',
    OPEN: 'Open',
    PARTIAL: 'Partial',
    FILLED: 'Filled',
    CANCELLED: 'Cancelled',
    REJECTED: 'Rejected',
    EXPIRED: 'Expired',
  }
  return labels[value] || 'Unknown'
}

function activeOrderStatus(value) {
  return value === 2 || value === 3 || value === 'OPEN' || value === 'PARTIAL'
}

function orderRejectMessage(body) {
  const order = body?.order || body
  const code = body?.reject_code || body?.rejectCode || order?.reject_code || order?.rejectCode
  const reason = body?.reject_reason || body?.rejectReason || order?.reject_reason || order?.rejectReason
  const status = order?.status
  if (!code && status !== 6 && status !== 'REJECTED') return ''
  const label = code ? String(code).replaceAll('_', ' ').toLowerCase() : 'order rejected'
  return reason ? `${label}: ${reason}` : label
}

function buildTradeConfirmation(order = {}, payload = {}) {
  const statusValue = order.status ?? payload.status
  const filledCount = Number(order.filled_count ?? order.filledCount ?? payload.filled_count ?? 0)
  const count = Number(order.count ?? payload.count ?? 0)
  let status = orderStatusLabel(statusValue)
  if (count > 0 && filledCount >= count) status = 'Filled'
  if (status === 'Unknown') status = payload.order_type === 'LIMIT' ? 'Accepted' : 'Submitted'

  const side = order.side ?? payload.side
  const action = order.action ?? payload.action
  const direction = side === 'LONG' || side === 3
    ? (action === 'SELL' || action === 2 ? 'Sell / Short' : 'Buy / Long')
    : (() => {
      const intent = binaryIntent({ side, action, client_order_id: order.client_order_id ?? payload.client_order_id }, 0)
      return `${intent.action} ${intent.side}`
    })()

  return {
    ticker: order.ticker || payload.ticker || 'Unknown contract',
    direction,
    status,
    filledCount,
    count,
    orderType: order.order_type || order.orderType || payload.order_type || 'MARKET',
  }
}

function bookRowKey(level, type) {
  const price = level.price_ticks ?? level.priceTicks
  const qty = level.total_qty ?? level.totalQty
  const count = level.order_count ?? level.orderCount
  return `${type}-${price}-${qty}-${count}`
}

function mergeRecentFills(current, incoming, tickers) {
  const visible = new Set(tickers)
  const byTicker = new Map()
  for (const fill of [...current, ...incoming]) {
    if (!visible.has(fill.ticker)) continue
    const tickerFills = byTicker.get(fill.ticker) || new Map()
    tickerFills.set(fill.fill_id || fill.fillId || `${fill.ticker}-${fillSeq(fill)}-${fill.count}`, fill)
    byTicker.set(fill.ticker, tickerFills)
  }
  return [...byTicker.values()].flatMap((tickerFills) => (
      [...tickerFills.values()]
        .sort((a, b) => fillSeq(a) - fillSeq(b))
      .slice(-FILL_HISTORY_LIMIT)
  ))
}

function fillSeq(fill) {
  return Number(fill?.global_seq || fill?.globalSeq || fill?.seq || 0)
}

function positionQty(position) {
  return Number(position?.net_qty ?? position?.netQty ?? 0)
}

function positionAvgMicro(position) {
  return Number(position?.avg_cost_micro_usdc ?? position?.avgCostMicroUsdc ?? 0)
}

function maxExitOrderCount(action, priceTicks) {
  const holdTicks = action === 'SELL' ? 100 - Number(priceTicks || 0) : Number(priceTicks || 0)
  return Math.max(1, Math.floor(DEMO_MAX_ORDER_CENTS / Math.max(1, holdTicks)))
}

function livePnlMicro(position, markTicks, market) {
  const qty = positionQty(position)
  if (!qty || !markTicks) return 0
  if (isFutureMarket(market)) {
    const avgTicks = avgPriceTicks(position)
    const multiplier = futureTickValueMicro(market)
    if (!avgTicks || !multiplier) return 0
    const lower = Number(market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 0)
    const upper = Number(market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 0)
    const mark = Math.max(lower, Math.min(upper, Number(markTicks || 0)))
    const signedDelta = qty > 0 ? mark - avgTicks : avgTicks - mark
    return signedDelta * Math.abs(qty) * multiplier
  }
  const avg = positionAvgMicro(position)
  const mark = Number(markTicks || 0) * 10000
  if (!avg || !mark) return 0
  return (mark - avg) * qty
}

function positionValueMicro(position, markTicks, market) {
  const qty = Math.abs(positionQty(position))
  const mark = Number(markTicks || 0)
  if (!qty || !mark) return 0
  if (isFutureMarket(market)) {
    const lower = Number(market?.lower_bound_ticks ?? market?.lowerBoundTicks ?? 0)
    const upper = Number(market?.upper_bound_ticks ?? market?.upperBoundTicks ?? 0)
    const clampedMark = Math.max(lower, Math.min(upper, mark))
    const distance = positionQty(position) >= 0 ? clampedMark - lower : upper - clampedMark
    return Math.max(0, distance) * qty * futureTickValueMicro(market)
  }
  return qty * mark * 10000
}

function pnlClassName(value) {
  if (value > 0) return 'pnl-positive'
  if (value < 0) return 'pnl-negative'
  return 'pnl-flat'
}

// Epoch seconds from either shape the API uses: { seconds } or an ISO string.
function epochSeconds(value) {
  if (!value) return 0
  if (typeof value === 'object' && value.seconds != null) return Number(value.seconds) || 0
  const ms = new Date(value).getTime()
  return Number.isFinite(ms) ? Math.floor(ms / 1000) : 0
}

function formatDate(value) {
  const seconds = epochSeconds(value)
  if (!seconds) return ''
  return new Date(seconds * 1000).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })
}

function formatSettlementRule(value) {
  if (!value) return 'Not published'
  let rule = value
  if (typeof value === 'string') {
    try {
      rule = JSON.parse(value)
    } catch {
      return value
    }
  }
  if (rule?.type === 'categorical_equals') {
    const values = Array.isArray(rule.yes_values) ? rule.yes_values.join(', ') : 'YES'
    return `Yes/No: ${values}`
  }
  if (rule?.type === 'scalar_numeric') return 'Futures value'
  if (rule?.type === 'binary_event') return 'Yes/No event'
  return rule?.type || 'Configured rule'
}

function formatTime(value) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return '--'
  return date.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' })
}

function marketSettlement(market) {
  const question = String(market?.question || market?.underlying || '')
  const month = '(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)(?:ember|uary|rch|il|e|y|ne|ly|ust|tember|ober)?'
  const dayFirst = question.match(new RegExp(`(?:\\b|on |after |before |by |at )([0-9]{1,2})(?:\\s*[–-]\\s*[0-9]{1,2})?\\s+${month}\\s+([0-9]{4})`, 'i'))
  const monthFirst = question.match(new RegExp(`\\b${month}\\s+([0-9]{1,2}),?\\s+([0-9]{4})`, 'i'))
  if (dayFirst) return dateOnlyUtc(dayFirst[3], dayFirst[2], dayFirst[1])
  if (monthFirst) return dateOnlyUtc(monthFirst[3], monthFirst[1], monthFirst[2])
  const raw = market?.close_at || market?.closeAt || market?.expected_resolution_at || market?.expectedResolutionAt
  if (!raw) return 'recurring'
  if (typeof raw === 'object' && raw.seconds != null) {
    const ms = Number(raw.seconds) * 1000 + Math.round(Number(raw.nanos || 0) / 1e6)
    return Number.isFinite(ms) ? new Date(ms).toISOString().slice(0, 10) : 'recurring'
  }
  const numeric = Number(raw)
  if (Number.isFinite(numeric) && numeric > 0) {
    const ms = numeric < 1e12 ? numeric * 1000 : numeric
    return new Date(ms).toISOString().slice(0, 10)
  }
  const parsed = Date.parse(raw)
  return Number.isFinite(parsed) ? new Date(parsed).toISOString().slice(0, 10) : 'recurring'
}

function dateOnlyUtc(year, month, day) {
  const date = new Date(`${month} ${day}, ${year} UTC`)
  return Number.isNaN(date.getTime()) ? 'recurring' : date.toISOString().slice(0, 10)
}

function formatUSDC(value = 0) {
  return `$${(Number(value || 0) / 1_000_000).toLocaleString(undefined, { maximumFractionDigits: 2 })}`
}

function formatSignedUSDC(value = 0) {
  const dollars = Number(value || 0) / 1_000_000
  const sign = dollars > 0 ? '+' : dollars < 0 ? '-' : ''
  return `${sign}$${Math.abs(dollars).toLocaleString(undefined, { maximumFractionDigits: 2 })}`
}

function spread(book) {
  const bid = Number(book?.bids?.[0]?.price_ticks || book?.bids?.[0]?.priceTicks || 0)
  const ask = Number(book?.asks?.[0]?.price_ticks || book?.asks?.[0]?.priceTicks || 0)
  if (!bid || !ask) return '--'
  return Math.max(0, ask - bid)
}

export default App
