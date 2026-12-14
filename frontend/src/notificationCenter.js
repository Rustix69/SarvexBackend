// Pure helpers for the notification centre (NotificationCenter.jsx): turning API rows and live frames
// into one item shape, sorting, unread counts and time labels. No React here, so node --test covers it.
//
// Sources (see the notifications plan):
//   GET /v1/announcements          platform-wide Updates and New listings
//   GET /v1/polls?status=open      Vote tab
//   GET /v1/account/notifications  the existing per-account notifications (Account tab)

export const TABS = [
  { id: 'updates', label: 'Updates' },
  { id: 'listings', label: 'New listings' },
  { id: 'votes', label: 'Vote' },
  { id: 'account', label: 'Account', private: true },
]

export const SIZE_BUCKETS = [
  { id: 'LT_100', label: '< $100' },
  { id: '100_1K', label: '$100–1k' },
  { id: '1K_10K', label: '$1k–10k' },
  { id: 'GT_10K', label: '> $10k' },
]

const ms = (value) => {
  if (value == null) return null
  const t = typeof value === 'number' ? value : Date.parse(value)
  return Number.isFinite(t) ? t : null
}

/** A platform announcement: `category` UPDATE goes to Updates, LISTING to New listings, VOTE is shown via its poll. */
export function normalizeAnnouncement(a) {
  const category = String(a.category || 'UPDATE').toUpperCase()
  return {
    key: `a:${a.announcement_id}`,
    source: 'announcement',
    id: a.announcement_id,
    tab: category === 'LISTING' ? 'listings' : category === 'VOTE' ? 'votes' : 'updates',
    important: String(a.severity || '').toUpperCase() === 'IMPORTANT',
    title: a.title || '',
    body: a.body || '',
    link: a.link_kind ? { kind: String(a.link_kind).toUpperCase(), ref: a.link_ref } : null,
    meta: a.meta || {},
    at: ms(a.published_at || a.created_at) ?? 0,
    edited: Boolean(a.edited),
    read: Boolean(a.read),
  }
}

/** Results as the server sends them (`interested`, `not_interested`, `total`, `sizes`), or null. */
export function normalizeResults(r) {
  if (!r) return null
  const interested = Number(r.interested) || 0
  const notInterested = Number(r.not_interested ?? r.notInterested) || 0
  return { interested, notInterested, sizes: r.sizes || null }
}

/** A poll on a requested contract. It counts as read once you have voted on it. */
export function normalizePoll(p) {
  return {
    key: `p:${p.poll_id}`,
    source: 'poll',
    id: p.poll_id,
    tab: 'votes',
    important: false,
    title: p.question || '',
    body: p.details || '',
    kind: p.kind || 'BINARY',
    category: p.category || '',
    at: ms(p.opens_at || p.created_at) ?? 0,
    closesAt: ms(p.closes_at),
    status: p.status || 'OPEN',
    outcome: p.outcome || null,
    myVote: p.my_vote ? { choice: p.my_vote.choice, size: p.my_vote.size_bucket || null } : null,
    results: normalizeResults(p.results),
    read: Boolean(p.my_vote) || Boolean(p.read),
  }
}

const ACCOUNT_KIND_LABEL = {
  TRIGGER_FIRED: 'Stop triggered', TRIGGER_REJECTED: 'Stop rejected', DEAD_MAN_SWITCH_FIRED: 'Orders cancelled',
  LIMITS_TIGHTENED: 'Limits lowered', API_KEY_CREATED: 'API key created', API_KEY_REVOKED: 'API key revoked',
  REQUEST_UNDER_REVIEW: 'Request under review', REQUEST_IN_VOTE: 'Request in a vote', REQUEST_LISTED: 'Request listed',
  REQUEST_DECLINED: 'Request declined', REQUEST_MERGED: 'Request combined', POLL_LISTED: 'Voted contract live', CONTRACT_NOTICE: 'Contract notice',
}

/** One of the existing per-account notifications (stop fired, limits lowered, request status...). */
export function normalizeAccountNotification(n) {
  const kind = String(n.kind || '')
  return {
    key: `n:${n.notification_id}`,
    source: 'account',
    id: n.notification_id,
    tab: 'account',
    important: kind === 'CONTRACT_NOTICE' || kind === 'DEAD_MAN_SWITCH_FIRED',
    title: n.title || ACCOUNT_KIND_LABEL[kind] || 'Account',
    body: n.message || '',
    kind,
    kindLabel: ACCOUNT_KIND_LABEL[kind] || 'Account',
    link: n.data?.ticker ? { kind: 'MARKET', ref: n.data.ticker }
      : n.data?.event_ticker ? { kind: 'EVENT', ref: n.data.event_ticker }
      : kind.startsWith('REQUEST_') ? { kind: 'REQUESTS', ref: null } : null,
    at: ms(n.created_at) ?? 0,
    read: Boolean(n.read_at),
  }
}

/** A live WebSocket frame as an item, or null for frames that are not new items. */
export function frameToItem(frame, signedIn = false) {
  if (!frame || typeof frame !== 'object') return null
  if (frame.type === 'announcement') return normalizeAnnouncement({ ...frame, read: false })
  if (frame.type === 'notification') return normalizeAccountNotification({ ...frame, read_at: null })
  if (frame.type === 'poll_opened') {
    return normalizePoll({ ...frame, status: 'OPEN', results: signedIn ? { interested: 0, not_interested: 0 } : null })
  }
  return null
}

/**
 * Applies one live frame from the `announcements` / `notifications` channels to the item list:
 * new or edited items, withdrawn items, votes opening and closing, and live vote counts (signed in only).
 * Frames this panel does not use leave the list as it is (the same array).
 */
export function applyLiveFrame(items, frame, signedIn = false) {
  if (!frame || typeof frame !== 'object') return items
  switch (frame.type) {
    case 'announcement_withdrawn':
      return items.filter((item) => item.key !== `a:${frame.announcement_id}`)
    case 'poll_closed':
      return items.map((item) => (item.key === `p:${frame.poll_id}`
        ? { ...item, status: frame.status || 'CLOSED', outcome: frame.outcome || null }
        : item))
    case 'poll_counts': {
      if (!signedIn) return items
      const key = `p:${frame.poll_id}`
      if (!items.some((item) => item.key === key)) return items
      return items.map((item) => (item.key === key
        ? { ...item, results: { ...(item.results || {}), interested: Number(frame.interested) || 0, notInterested: Number(frame.not_interested) || 0 } }
        : item))
    }
    default: {
      const item = frameToItem(frame, signedIn)
      return item ? mergeItems(items, [item]) : items
    }
  }
}

/** Adds or replaces items by key; a live copy never turns an item you already read back to unread. */
export function mergeItems(current, incoming) {
  const byKey = new Map(current.map((item) => [item.key, item]))
  for (const item of incoming) {
    const old = byKey.get(item.key)
    // A live copy of a poll keeps your own vote and the counts already known.
    const keep = old?.source === 'poll' ? { myVote: old.myVote, results: item.results || old.results } : {}
    byKey.set(item.key, old ? { ...old, ...item, ...keep, read: old.read || item.read } : item)
  }
  return [...byKey.values()]
}

/** Important unread items first, then newest first. */
export function sortItems(items) {
  return [...items].sort((a, b) => {
    const pa = a.important && !a.read ? 1 : 0
    const pb = b.important && !b.read ? 1 : 0
    return pb - pa || b.at - a.at
  })
}

/** A poll is read once you have voted on it (and unread again if you take the vote back). */
const isRead = (item) => (item.source === 'poll' ? Boolean(item.myVote) : item.read)

/** Unread count per tab id, plus `total`. Polls that are closed do not count. */
export function unreadByTab(items) {
  const out = { updates: 0, listings: 0, votes: 0, account: 0, total: 0 }
  for (const item of items) {
    if (isRead(item) || (item.source === 'poll' && item.status !== 'OPEN')) continue
    if (out[item.tab] == null) continue
    out[item.tab] += 1
    out.total += 1
  }
  return out
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

/** "just now", "5m", "3h", "2d", then "12 Mar" (and the year when it is not this year). */
export function timeAgo(at, now = Date.now()) {
  const s = Math.max(0, Math.round((now - at) / 1000))
  if (s < 45) return 'just now'
  if (s < 3600) return `${Math.round(s / 60)}m`
  if (s < 86400) return `${Math.round(s / 3600)}h`
  if (s < 7 * 86400) return `${Math.round(s / 86400)}d`
  const d = new Date(at), n = new Date(now)
  return `${d.getDate()} ${MONTHS[d.getMonth()]}${d.getFullYear() === n.getFullYear() ? '' : ` ${d.getFullYear()}`}`
}

/** "Closes in 3d", "Closes in 5h", "Closes in 12m", "Closed". */
export function timeLeft(closesAt, now = Date.now()) {
  if (closesAt == null) return ''
  const s = Math.round((closesAt - now) / 1000)
  if (s <= 0) return 'Closed'
  if (s < 3600) return `Closes in ${Math.max(1, Math.round(s / 60))}m`
  if (s < 86400) return `Closes in ${Math.round(s / 3600)}h`
  return `Closes in ${Math.round(s / 86400)}d`
}

/** Interested share in whole percent and the total, or null with no votes. */
export function voteShare(results) {
  if (!results) return null
  const total = results.interested + results.notInterested
  if (!total) return { interested: 0, notInterested: 0, total: 0 }
  const interested = Math.round((results.interested / total) * 100)
  return { interested, notInterested: 100 - interested, total }
}

/** Applies your own vote to a poll before the server answers, keeping the totals consistent. */
export function applyVote(poll, choice, size = null) {
  const prev = poll.myVote?.choice
  const r = { ...(poll.results || { interested: 0, notInterested: 0 }) }
  const field = (c) => (c === 'INTERESTED' ? 'interested' : 'notInterested')
  if (prev && prev !== choice) r[field(prev)] = Math.max(0, r[field(prev)] - 1)
  if (prev !== choice) r[field(choice)] += 1
  return { ...poll, myVote: { choice, size: size ?? (prev === choice ? poll.myVote?.size ?? null : null) }, results: poll.results ? r : poll.results, read: true }
}

/** Takes your vote back before the server answers. */
export function removeVote(poll) {
  const prev = poll.myVote?.choice
  if (!prev) return poll
  const r = poll.results ? { ...poll.results } : null
  if (r) {
    const field = prev === 'INTERESTED' ? 'interested' : 'notInterested'
    r[field] = Math.max(0, r[field] - 1)
  }
  return { ...poll, myVote: null, results: r, read: false }
}

/** What a click on a vote button does: vote, switch, or (same choice again) take the vote back. */
export const voteAction = (poll, choice) => (poll.myVote?.choice === choice ? 'unvote' : 'vote')

/** Trade-size counts in panel order, for the breakdown under the bar. */
export function sizeBreakdown(results) {
  if (!results?.sizes) return []
  return SIZE_BUCKETS.map((b) => ({ ...b, count: Number(results.sizes[b.id]) || 0 })).filter((b) => b.count > 0)
}

/** The reader's language as a two-letter code for the API (`hi-IN` → `hi`); English when unknown. */
export function readerLang(nav = typeof navigator === 'undefined' ? null : navigator) {
  const raw = (nav?.languages && nav.languages[0]) || nav?.language || 'en'
  const code = String(raw).trim().split(/[-_]/)[0].toLowerCase()
  return /^[a-z]{2}$/.test(code) ? code : 'en'
}

/** `path` with `lang=` added when the reader is not on English. */
export function withLang(path, lang) {
  if (!lang || lang === 'en') return path
  return `${path}${path.includes('?') ? '&' : '?'}lang=${encodeURIComponent(lang)}`
}

/** "9+" past nine. */
export const badgeText = (n) => (n > 9 ? '9+' : String(n))
