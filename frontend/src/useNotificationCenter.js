// State for the notification centre (see NotificationCenter.jsx): loading, live WebSocket frames,
// read state, votes and toasts. Called once in App so the bell, banner and toasts share it.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  applyLiveFrame, applyVote, normalizeAccountNotification, normalizeAnnouncement, normalizePoll,
  readerLang, removeVote, sortItems, unreadByTab, withLang,
} from './notificationCenter'

const READ_KEY = 'sarvex_nc_read'
const TAB_KEY = 'sarvex_nc_tab'
const REFRESH_MS = 120000
const TOAST_MS = 6500

export const loadLocal = (key, fallback) => {
  try { const raw = window.localStorage.getItem(key); return raw ? JSON.parse(raw) : fallback } catch { return fallback }
}
export const saveLocal = (key, value) => {
  try { window.localStorage.setItem(key, JSON.stringify(value)) } catch { /* storage unavailable */ }
}

const isDemo = () => {
  if (import.meta.env.VITE_NOTIFICATIONS_DEMO === '1') return true
  try { return new URLSearchParams(window.location.search).get('nc_demo') === '1' } catch { return false }
}

function demoItems(now) {
  const h = 3600_000
  return [
    normalizeAnnouncement({ announcement_id: 101, category: 'UPDATE', severity: 'IMPORTANT', title: 'Scheduled maintenance Sunday 02:00–02:30 IST', body: 'Order entry pauses for 30 minutes. Resting orders stay on the book.', published_at: now - 40 * 60_000 }),
    normalizeAnnouncement({ announcement_id: 102, category: 'UPDATE', title: 'Cross margin now covers futures', body: 'Futures positions now offset binary positions on the same event.', published_at: now - 26 * h }),
    normalizeAnnouncement({ announcement_id: 103, category: 'UPDATE', title: 'Faster settlement for India CPI', body: 'Results now settle within 15 minutes of the MOSPI release.', published_at: now - 4 * 86400_000, read: true }),
    normalizeAnnouncement({ announcement_id: 201, category: 'LISTING', title: 'RBI repo rate — February meeting', body: '5 strikes from 5.25% to 6.25%. Trading opens now.', link_kind: 'SERIES', link_ref: 'INREPO', meta: { strikes: 5 }, published_at: now - 2 * h }),
    normalizeAnnouncement({ announcement_id: 202, category: 'LISTING', title: 'NVIDIA Q4 revenue', body: 'Above $40B / $42B / $44B. Closes at the earnings release.', link_kind: 'SERIES', link_ref: 'NVDAREV', meta: { strikes: 3 }, published_at: now - 9 * h }),
    normalizeAnnouncement({ announcement_id: 203, category: 'LISTING', title: 'USDINR above 86 by month end', body: 'Listed after 312 people voted for it.', published_at: now - 3 * 86400_000, read: true }),
    normalizePoll({ poll_id: 301, question: 'Will NIFTY 50 close above 26,000 on 31 Mar?', details: 'Requested by 14 traders. Binary, weekly strikes.', kind: 'BINARY', category: 'Indices', opens_at: now - 5 * h, closes_at: now + 3 * 86400_000, results: { interested: 212, not_interested: 41 } }),
    normalizePoll({ poll_id: 302, question: 'UAE non-oil GDP growth, Q1 2027', details: 'Ranges of 0.5 pp. Settles on the FCSC release.', kind: 'BINARY', category: 'Economics', opens_at: now - 30 * h, closes_at: now + 20 * h, results: { interested: 58, not_interested: 33 } }),
    normalizePoll({ poll_id: 303, question: 'Brent crude monthly average (futures)', details: 'Cash-settled future on the monthly average.', kind: 'FUTURE', category: 'Commodities', opens_at: now - 2 * 86400_000, closes_at: now + 5 * 86400_000, my_vote: { choice: 'INTERESTED', size_bucket: '1K_10K' }, results: { interested: 97, not_interested: 12 } }),
    normalizeAccountNotification({ notification_id: 401, kind: 'REQUEST_IN_VOTE', title: 'Your request is up for a vote', message: '“NIFTY 50 above 26,000” is now open for votes until 11 Dec.', created_at: now - 5 * h }),
    normalizeAccountNotification({ notification_id: 402, kind: 'TRIGGER_FIRED', title: 'Stop triggered', message: 'Sell 40 YES at 62¢ sent.', data: { ticker: 'SX-INCPI-26JAN-T4.5' }, created_at: now - 27 * h, read_at: now - 20 * h }),
  ]
}

/** All state and actions for the notification centre. Call once in App. */
export function useNotificationCenter({ api, token, wsBase }) {
  const [demo] = useState(isDemo)
  // Items come back in the reader's language where an approved translation exists, else English.
  const [lang] = useState(() => readerLang())
  const [items, setItems] = useState([])
  const [status, setStatus] = useState({ loading: false, missing: {} })
  const [toasts, setToasts] = useState([])
  const [error, setError] = useState('')
  const localRead = useRef(new Set(loadLocal(READ_KEY, [])))

  // Logged-out read state for announcements lives in this browser only.
  const withLocalRead = useCallback((list) => (token ? list : list.map((item) => (localRead.current.has(item.key) ? { ...item, read: true } : item))), [token])

  const load = useCallback(async () => {
    if (demo) {
      setItems((current) => (current.length ? current : demoItems(Date.now())))
      return
    }
    setStatus((s) => ({ ...s, loading: true }))
    const missing = {}
    const grab = (path, opts, pick, normalize, name) => api(path, opts)
      .then((body) => (pick(body) || []).map(normalize))
      .catch(() => { missing[name] = true; return [] })
    const [ann, polls, account] = await Promise.all([
      grab(withLang('/v1/announcements?limit=50', lang), { auth: Boolean(token) }, (b) => b?.announcements, normalizeAnnouncement, 'announcements'),
      grab(withLang('/v1/polls?status=open', lang), { auth: Boolean(token) }, (b) => b?.polls, normalizePoll, 'polls'),
      token ? grab('/v1/account/notifications?limit=50', {}, (b) => b?.notifications, normalizeAccountNotification, 'account') : Promise.resolve([]),
    ])
    // Fresh data replaces what we had, except the account list when signed out.
    setItems(withLocalRead([...ann, ...polls, ...account]))
    setStatus({ loading: false, missing })
  }, [api, token, demo, withLocalRead, lang])

  useEffect(() => {
    const first = window.setTimeout(load, 0)
    const id = window.setInterval(load, REFRESH_MS)
    return () => { window.clearTimeout(first); window.clearInterval(id) }
  }, [load])

  const pushToast = useCallback((item) => {
    setToasts((list) => [...list.filter((t) => t.key !== item.key), item].slice(-3))
    window.setTimeout(() => setToasts((list) => list.filter((t) => t.key !== item.key)), TOAST_MS)
  }, [])
  const dismissToast = useCallback((key) => setToasts((list) => list.filter((t) => t.key !== key)), [])

  // The bell's panel: open/closed and the tab, here so a toast can open the panel on the right tab.
  const [panel, setPanel] = useState(() => ({ open: false, tab: loadLocal(TAB_KEY, 'updates') }))
  const openPanel = useCallback((tab) => {
    setPanel((p) => ({ open: true, tab: tab || p.tab }))
    if (tab) saveLocal(TAB_KEY, tab)
  }, [])
  const closePanel = useCallback(() => setPanel((p) => ({ ...p, open: false })), [])
  const pickTab = useCallback((tab) => { setPanel((p) => ({ ...p, tab })); saveLocal(TAB_KEY, tab) }, [])

  // One live frame: update the list, and pop up important updates, new listings and new votes.
  // Live messages are in English; a reader on another language gets the item again in theirs.
  const refetchTranslated = useCallback((frame) => {
    if (demo || lang === 'en') return
    if (frame?.type === 'announcement') {
      api(withLang(`/v1/announcements/${encodeURIComponent(frame.announcement_id)}`, lang), { auth: Boolean(token) })
        .then((body) => {
          if (!body?.announcement || body.announcement.lang === 'en') return
          const fresh = normalizeAnnouncement(body.announcement)
          setItems((current) => current.map((item) => (item.key === fresh.key ? { ...item, title: fresh.title, body: fresh.body } : item)))
        })
        .catch(() => {})
    } else if (frame?.type === 'poll_opened') {
      api(withLang(`/v1/polls/${encodeURIComponent(frame.poll_id)}`, lang), { auth: Boolean(token) })
        .then((body) => {
          if (!body?.poll || body.poll.lang === 'en') return
          const fresh = normalizePoll(body.poll)
          setItems((current) => current.map((item) => (item.key === fresh.key ? { ...item, title: fresh.title, body: fresh.body } : item)))
        })
        .catch(() => {})
    }
  }, [api, token, demo, lang])

  const handleFrame = useCallback((frame) => {
    setItems((current) => applyLiveFrame(current, frame, Boolean(token)))
    refetchTranslated(frame)
    if (frame?.type === 'announcement') {
      const item = normalizeAnnouncement(frame)
      if (item.important || item.tab === 'listings') pushToast(item)
    } else if (frame?.type === 'poll_opened') {
      pushToast(normalizePoll(frame))
    } else if (frame?.type === 'announcement_withdrawn') {
      dismissToast(`a:${frame.announcement_id}`)
    }
  }, [token, pushToast, dismissToast, refetchTranslated])

  // Preview only (?nc_demo=1): votes keep arriving so the live bar can be seen moving.
  useEffect(() => {
    if (!demo) return undefined
    let n = 0
    const id = window.setInterval(() => {
      n += 1
      handleFrame({ type: 'poll_counts', poll_id: 301, interested: 212 + n * 3, not_interested: 41 + (n % 3 === 0 ? 1 : 0) })
      handleFrame({ type: 'poll_counts', poll_id: 302, interested: 58 + n, not_interested: 33 + n })
    }, 4000)
    return () => window.clearInterval(id)
  }, [demo, handleFrame])

  // Live frames: public announcements, plus your own notifications when signed in.
  useEffect(() => {
    if (demo || !wsBase) return undefined
    let socket
    let timer
    let delay = 3000
    let closed = false
    const connect = () => {
      try { socket = new WebSocket(wsBase) } catch { return }
      socket.onopen = () => {
        delay = 3000
        if (token) {
          socket.send(JSON.stringify({ op: 'auth', token }))
          socket.send(JSON.stringify({ op: 'subscribe', channel: 'notifications' }))
        }
        socket.send(JSON.stringify({ op: 'subscribe', channel: 'announcements' }))
      }
      socket.onmessage = (event) => {
        let frame
        try { frame = JSON.parse(event.data) } catch { return }
        handleFrame(frame)
      }
      socket.onclose = () => {
        if (closed) return
        timer = window.setTimeout(connect, delay)
        delay = Math.min(delay * 2, 30000)
      }
      socket.onerror = () => socket.close()
    }
    connect()
    return () => {
      closed = true
      window.clearTimeout(timer)
      if (socket) socket.close()
    }
  }, [wsBase, token, demo, handleFrame])

  const markRead = useCallback((targets) => {
    const unread = targets.filter((item) => !item.read && item.source !== 'poll')
    if (!unread.length) return
    const keys = new Set(unread.map((item) => item.key))
    setItems((current) => current.map((item) => (keys.has(item.key) ? { ...item, read: true } : item)))
    if (demo) return
    const annIds = unread.filter((i) => i.source === 'announcement').map((i) => i.id)
    const accIds = unread.filter((i) => i.source === 'account').map((i) => i.id)
    if (annIds.length) {
      if (token) api('/v1/announcements/read', { method: 'POST', body: JSON.stringify({ ids: annIds }) }).catch(() => {})
      else {
        unread.filter((i) => i.source === 'announcement').forEach((i) => localRead.current.add(i.key))
        saveLocal(READ_KEY, [...localRead.current].slice(-400))
      }
    }
    if (accIds.length && token) api('/v1/account/notifications/read', { method: 'POST', body: JSON.stringify({ ids: accIds }) }).catch(() => {})
  }, [api, token, demo])

  // The server's copy of a poll after your vote: it carries your vote and the latest counts.
  const takeServerPoll = useCallback((poll) => {
    const fresh = normalizePoll(poll)
    setItems((current) => current.map((item) => (item.key === fresh.key ? fresh : item)))
  }, [])

  const vote = useCallback(async (poll, choice, size = null) => {
    const before = poll
    setItems((current) => current.map((item) => (item.key === poll.key ? applyVote(item, choice, size) : item)))
    setError('')
    if (demo) return
    try {
      const body = await api(withLang(`/v1/polls/${encodeURIComponent(poll.id)}/vote`, lang), { method: 'POST', body: JSON.stringify(size ? { choice, size_bucket: size } : { choice }) })
      if (body?.poll) takeServerPoll(body.poll)
    } catch (err) {
      setItems((current) => current.map((item) => (item.key === poll.key ? before : item)))
      setError(err.message || 'Vote not saved')
    }
  }, [api, demo, takeServerPoll, lang])

  const unvote = useCallback(async (poll) => {
    const before = poll
    setItems((current) => current.map((item) => (item.key === poll.key ? removeVote(item) : item)))
    setError('')
    if (demo) return
    try {
      const body = await api(withLang(`/v1/polls/${encodeURIComponent(poll.id)}/vote`, lang), { method: 'DELETE' })
      if (body?.poll) takeServerPoll(body.poll)
    } catch (err) {
      setItems((current) => current.map((item) => (item.key === poll.key ? before : item)))
      setError(err.message || 'Vote not taken back')
    }
  }, [api, demo, takeServerPoll, lang])

  // Account items only show when signed in (they can linger briefly after logging out).
  const visible = useMemo(() => (token ? items : items.filter((item) => item.source !== 'account')), [items, token])
  const sorted = useMemo(() => sortItems(visible), [visible])
  const counts = useMemo(() => unreadByTab(visible), [visible])
  const banner = useMemo(() => sorted.find((item) => item.important && !item.read && item.source === 'announcement') || null, [sorted])

  return {
    items: sorted, counts, status, banner, toasts, error, demo, signedIn: Boolean(token), panel, lang,
    load, markRead, vote, unvote, dismissToast, openPanel, closePanel, pickTab, clearError: () => setError(''),
  }
}

