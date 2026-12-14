// Pure helpers for the admin Comms page (AdminComms.jsx): reading the live feed, applying live
// vote counts, and the small calculations the page shows. No React, so node --test covers it.

/**
 * Extension point for the AI module. Each entry is an async function that returns a draft for one
 * form; the page shows a "Draft with AI" button for an entry only when GET /admin/v1/config says
 * `ai_enabled` and the entry exists. Empty until the AI module adds its file, for example:
 *   aiActions.voteQuestion = async ({ request, call }) => ({ question, details, ai_run_id })
 *   aiActions.declineReason = async ({ request, call }) => ({ reason, ai_run_id })
 *   aiActions.announcement = async ({ form, call }) => ({ title, body, category, important, ai_run_id })
 *   aiActions.outcomeNote = async ({ poll, call }) => ({ note, ai_run_id })
 */
export const aiActions = {}

/** Whether to show the AI button for one form. */
export const aiReady = (settings, name) => Boolean(settings?.ai_enabled && typeof aiActions[name] === 'function')

/** Adds `ai_run_id` to a request body when the text came from an AI draft. */
export const withAiRun = (body, aiRunId) => (aiRunId ? { ...body, ai_run_id: aiRunId } : body)

/**
 * Splits server-sent-event text into the JSON objects on its `data:` lines.
 * Returns the parsed events and the unfinished tail to keep for the next chunk.
 */
export function parseSse(buffer) {
  const events = []
  const blocks = buffer.split(/\r?\n\r?\n/)
  const rest = blocks.pop() ?? ''
  for (const block of blocks) {
    const data = block
      .split(/\r?\n/)
      .filter((line) => line.startsWith('data:'))
      .map((line) => line.slice(5).replace(/^ /, ''))
      .join('\n')
    if (!data) continue // keep-alive comments and empty events
    try {
      events.push(JSON.parse(data))
    } catch {
      // A malformed event is skipped; the next resync reloads the lists anyway.
    }
  }
  return { events, rest }
}

/** What a live event asks the page to do: update counts in place, or reload some lists. */
export function liveAction(event) {
  switch (event?.type) {
    case 'poll_counts': return { kind: 'counts' }
    case 'poll_opened':
    case 'poll_closed': return { kind: 'reload', lists: ['polls', 'requests'] }
    case 'announcement':
    case 'announcement_withdrawn': return { kind: 'reload', lists: ['announcements'] }
    case 'resync': return { kind: 'reload', lists: ['polls', 'requests', 'announcements'] }
    default: return { kind: 'none' }
  }
}

/** Applies a live `poll_counts` event to the admin poll list, marking when it last moved. */
export function applyCounts(polls, event, now = Date.now()) {
  if (!Array.isArray(polls) || event?.type !== 'poll_counts') return polls
  let changed = false
  const next = polls.map((p) => {
    if (p.poll_id !== event.poll_id) return p
    changed = true
    const interested = Number(event.interested) || 0
    const notInterested = Number(event.not_interested) || 0
    const total = interested + notInterested
    return {
      ...p,
      interested,
      not_interested: notInterested,
      total,
      interested_share: total ? Math.round((interested / total) * 100) : null,
      moved_at: now,
    }
  })
  return changed ? next : polls
}

/** "3d 4h left", "5h left", "12m left", "ended". */
export function timeLeftLabel(closesAt, now = Date.now()) {
  const t = Date.parse(closesAt)
  if (!Number.isFinite(t)) return ''
  const s = Math.round((t - now) / 1000)
  if (s <= 0) return 'ended'
  const d = Math.floor(s / 86400)
  const h = Math.floor((s % 86400) / 3600)
  const m = Math.max(1, Math.floor((s % 3600) / 60))
  if (d > 0) return `${d}d ${h}h left`
  if (h > 0) return `${h}h left`
  return `${m}m left`
}

/** Which buttons a poll gets: close it, record its outcome, or nothing. */
export function pollActions(poll, now = Date.now()) {
  const ended = Date.parse(poll.closes_at) <= now
  if (poll.status === 'OPEN' && !ended) return ['close']
  if ((poll.status === 'CLOSED' || (poll.status === 'OPEN' && ended)) && !poll.outcome) return ['outcome']
  return []
}

/** Which buttons a request gets. A merged request follows its main one and gets none. */
export function requestActions(request) {
  if (request.merged_into) return []
  switch (request.status) {
    case 'REQUESTED': return ['review', 'vote', 'merge', 'decline']
    case 'UNDER_REVIEW': return ['vote', 'merge', 'decline']
    default: return []
  }
}

/** Requests another can be merged into: not itself, not merged, still open; same category first, then newest. */
export function mergeTargets(requests, source) {
  return (requests || [])
    .filter((r) => r.request_id !== source.request_id && !r.merged_into && ['REQUESTED', 'UNDER_REVIEW', 'IN_VOTE'].includes(r.status))
    .sort((a, b) => (Number(b.category === source.category) - Number(a.category === source.category))
      || Date.parse(b.created_at) - Date.parse(a.created_at))
}

/** Starting values of the Open vote dialog: the request's own text, or an AI draft's. */
export function voteDialogStart(request, draft = null) {
  return {
    question: draft?.question ?? request.question,
    details: draft?.details ?? '',
    days: draft?.days ?? 7,
    aiRunId: draft?.ai_run_id ?? null,
  }
}

/** Problems with the Open vote dialog; empty when it can be sent. */
export function voteDialogProblems(form) {
  const out = []
  const q = form.question.trim()
  if (q.length < 10 || q.length > 300) out.push('Question: 10 to 300 characters.')
  if (form.details.length > 400) out.push('Details: at most 400 characters.')
  const d = Number(form.days)
  if (!(d >= 1 && d <= 14)) out.push('A vote runs 1 to 14 days.')
  return out
}

const FLAG_TEXT = {
  MANY_NEW_ACCOUNTS: 'Many votes from accounts under a week old',
  VOTE_BURST: 'Many votes arrived within 10 minutes',
}

/** The warning signals of a vote, as lines for the page. */
export function signalLines(signals) {
  if (!signals || !signals.voters) return { lines: [], flags: [] }
  return {
    lines: [
      `${signals.new_accounts} of ${signals.voters} voters had accounts under a week old (${signals.new_account_pct}%)`,
      `Busiest 10 minutes: ${signals.busiest_10_min} votes (${signals.busiest_10_min_pct}%)`,
    ],
    flags: (signals.flags || []).map((f) => FLAG_TEXT[f] || f),
  }
}

/** "Asked by" for a request row (older servers send only same_count). */
export const askedBy = (r) => Number(r.asked_by ?? r.same_count ?? 1) || 1

/** Which buttons an announcement gets. */
export function announcementActions(a) {
  switch (a.status) {
    case 'DRAFT': return ['edit', 'publish', 'schedule', 'withdraw']
    case 'SCHEDULED': return ['edit', 'publish', 'withdraw']
    case 'PUBLISHED': return ['edit', 'withdraw']
    default: return []
  }
}

/** The body for create/edit from the form, leaving out empty optional fields. */
export function announcementBody(form) {
  const body = {
    category: form.category,
    severity: form.important ? 'IMPORTANT' : 'INFO',
    title: form.title.trim(),
    body: form.body.trim(),
  }
  if (form.linkKind) {
    body.link_kind = form.linkKind
    if (form.linkKind !== 'REQUESTS') body.link_ref = form.linkRef.trim()
  } else {
    body.link_kind = ''
  }
  if (form.expires) body.expires_at = new Date(form.expires).toISOString()
  else body.clear_expiry = true
  return body
}

/** Problems to show before sending a form; empty when it can be sent. */
export function announcementProblems(form) {
  const out = []
  const title = form.title.trim()
  if (title.length < 5 || title.length > 120) out.push('Title: 5 to 120 characters.')
  if (form.body.length > 600) out.push('Text: at most 600 characters.')
  if (form.linkKind && form.linkKind !== 'REQUESTS' && !form.linkRef.trim()) out.push('The link needs a target.')
  if (form.linkKind === 'URL' && form.linkRef.trim() && !form.linkRef.trim().startsWith('https://')) out.push('A web link must start with https://')
  return out
}

/** `closes_at` for a vote of `days` days from now (whole days, 1 to 14). */
export function closesAtForDays(days, now = Date.now()) {
  const d = Math.min(14, Math.max(1, Math.round(Number(days) || 7)))
  return new Date(now + d * 86400000).toISOString()
}
