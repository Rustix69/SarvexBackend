// Admin "Comms" page: votes on requested contracts (live), the request queue, and announcements.
// Votes update live from GET /admin/v1/comms/live (server-sent events, read with fetch so the
// Bearer token can be sent). OWNER and OPERATOR can act; other roles see everything read-only.
import { useCallback, useEffect, useRef, useState } from 'react'
import {
  aiActions, aiReady, announcementActions, announcementBody, announcementProblems, applyCounts, askedBy, closesAtForDays,
  liveAction, mergeTargets, parseSse, pollActions, requestActions, signalLines, timeLeftLabel, voteDialogProblems,
  voteDialogStart, withAiRun,
} from './adminComms.js'

const CATEGORIES = ['Economics', 'Finance', 'Crypto', 'Commodities', 'Climate', 'Geopolitics / Shipping']
const SIZE_LABELS = { LT_100: '< $100', '100_1K': '$100–1k', '1K_10K': '$1k–10k', GT_10K: '> $10k' }
const EMPTY_FORM = { category: 'UPDATE', important: false, title: '', body: '', linkKind: '', linkRef: '', expires: '', aiRunId: null }
const dt = (iso) => (iso ? new Date(iso).toLocaleString() : '—')

/** Follows the live feed while mounted; reconnects with backoff. Returns the connection state. */
function useLiveFeed(base, token, onEvent, onSignOut) {
  const [state, setState] = useState('connecting')
  const handler = useRef(onEvent)
  useEffect(() => { handler.current = onEvent }, [onEvent])
  useEffect(() => {
    let stopped = false
    let timer
    let delay = 2000
    let controller
    const connect = async () => {
      controller = new AbortController()
      try {
        const res = await fetch(`${base}/admin/v1/comms/live`, { headers: { Authorization: `Bearer ${token}` }, signal: controller.signal })
        if (res.status === 401) { onSignOut(); return }
        if (!res.ok || !res.body) throw new Error(`live feed ${res.status}`)
        setState('live')
        delay = 2000
        const reader = res.body.getReader()
        const decoder = new TextDecoder()
        let buffer = ''
        for (;;) {
          const { value, done } = await reader.read()
          if (done) break
          const parsed = parseSse(buffer + decoder.decode(value, { stream: true }))
          buffer = parsed.rest
          parsed.events.forEach((event) => handler.current(event))
        }
      } catch {
        if (stopped) return
      }
      if (stopped) return
      setState('reconnecting')
      timer = setTimeout(connect, delay)
      delay = Math.min(delay * 2, 30000)
    }
    connect()
    return () => { stopped = true; clearTimeout(timer); controller?.abort() }
  }, [base, token, onSignOut])
  return state
}

export default function Comms({ token, operator, onSignOut, api, base }) {
  const writer = operator?.role === 'OWNER' || operator?.role === 'OPERATOR'
  const [tab, setTab] = useState('votes')
  const [polls, setPolls] = useState(null)
  const [requests, setRequests] = useState(null)
  const [announcements, setAnnouncements] = useState(null)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [lastVoteAt, setLastVoteAt] = useState(null)
  // What this admin-svc allows: AI buttons (once the AI module exists) and translation languages.
  const [settings, setSettings] = useState({ ai_enabled: false, languages: ['en'], can_write: writer })

  const call = useCallback(async (path, options = {}) => {
    try {
      return await api(path, { token, ...options })
    } catch (err) {
      if (err.status === 401) onSignOut()
      throw err
    }
  }, [api, token, onSignOut])

  const reload = useCallback((lists = ['polls', 'requests', 'announcements']) => {
    const fail = (err) => setError(err.message)
    if (lists.includes('polls')) call('/admin/v1/polls?limit=200').then((r) => setPolls(r.polls)).catch(fail)
    if (lists.includes('requests')) call('/admin/v1/requests?limit=300').then((r) => setRequests(r.requests)).catch(fail)
    if (lists.includes('announcements')) call('/admin/v1/announcements?limit=200').then((r) => setAnnouncements(r.announcements)).catch(fail)
  }, [call])

  useEffect(() => {
    const first = setTimeout(() => reload(), 0)
    call('/admin/v1/config').then(setSettings).catch(() => { /* older admin-svc: AI stays off */ })
    return () => clearTimeout(first)
  }, [reload, call])

  const onEvent = useCallback((event) => {
    const action = liveAction(event)
    if (action.kind === 'counts') {
      setPolls((list) => applyCounts(list, event))
      setLastVoteAt(Date.now())
    } else if (action.kind === 'reload') {
      reload(action.lists)
    }
  }, [reload])
  const live = useLiveFeed(base, token, onEvent, onSignOut)

  // Runs an action, shows its result, reloads what it touched.
  const act = useCallback(async (label, path, options, lists) => {
    setError('')
    setNotice('')
    try {
      const res = await call(path, options)
      setNotice(label)
      reload(lists)
      return res
    } catch (err) {
      setError(err.message)
      return null
    }
  }, [call, reload])

  const open = (polls || []).filter((p) => p.status === 'OPEN')
  const waiting = (requests || []).filter((r) => !r.merged_into && (r.status === 'REQUESTED' || r.status === 'UNDER_REVIEW'))

  return (
    <>
      <div className="cm-head">
        <h1 className="adm-h1">Comms</h1>
        <span className={`cm-live ${live}`} title="Votes, new votes and announcement changes arrive here as they happen">
          <i />{live === 'live' ? 'Live' : live === 'connecting' ? 'Connecting…' : 'Reconnecting…'}
          {lastVoteAt ? <em> · last vote {new Date(lastVoteAt).toLocaleTimeString()}</em> : null}
        </span>
      </div>
      <p className="adm-muted adm-small">Votes on requested contracts, the request queue and platform announcements. {writer ? '' : 'Your role can view but not change these.'}</p>
      <div className="adm-tabs" role="tablist">
        {[['votes', `Votes (${open.length} open)`], ['requests', `Requests (${waiting.length} waiting)`], ['announcements', 'Announcements']].map(([k, label]) => (
          <button key={k} role="tab" aria-selected={tab === k} className={tab === k ? 'on' : ''} onClick={() => setTab(k)}>{label}</button>
        ))}
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      {notice && !error && <p className="cm-notice" role="status">{notice}</p>}
      {tab === 'votes' && <Votes polls={polls} writer={writer} act={act} call={call} settings={settings} />}
      {tab === 'requests' && <Requests requests={requests} writer={writer} act={act} call={call} settings={settings} />}
      {tab === 'announcements' && <Announcements items={announcements} writer={writer} act={act} call={call} settings={settings} />}
    </>
  )
}

/** "Draft with AI" for one form; shows only when switched on and the AI module provides it. */
function AiButton({ settings, name, args, onDraft }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  if (!aiReady(settings, name)) return null
  const run = async () => {
    setBusy(true)
    setError('')
    try { onDraft(await aiActions[name](args)) } catch (err) { setError(err.message || 'No draft') } finally { setBusy(false) }
  }
  return (
    <span className="cm-ai">
      <button type="button" className="adm-ghost" disabled={busy} onClick={run}>{busy ? 'Drafting…' : 'Draft with AI'}</button>
      {error ? <span className="adm-error adm-small">{error}</span> : null}
    </span>
  )
}

// ---------------------------------------------------------------- votes

function Votes({ polls, writer, act, call, settings }) {
  const [form, setForm] = useState({ question: '', details: '', kind: 'BINARY', category: 'Finance', days: 7 })
  const [filter, setFilter] = useState('OPEN')
  const shown = (polls || []).filter((p) => (filter === 'ALL' ? true : filter === 'OPEN' ? p.status === 'OPEN' : p.status !== 'OPEN'))
  const start = async (e) => {
    e.preventDefault()
    const res = await act('Vote opened.', '/admin/v1/polls', {
      method: 'POST',
      body: { question: form.question, details: form.details, kind: form.kind, category: form.category, closes_at: closesAtForDays(form.days) },
    }, ['polls'])
    if (res) setForm({ ...form, question: '', details: '' })
  }
  return (
    <>
      {writer && (
        <details className="adm-card cm-new">
          <summary>Start a vote without a request</summary>
          <form className="adm-form" onSubmit={start}>
            <label className="adm-field cm-span2">Question<input value={form.question} onChange={(e) => setForm({ ...form, question: e.target.value })} placeholder="Will NIFTY 50 close above 26,000 on 31 Mar?" /></label>
            <label className="adm-field cm-span2">Details (optional)<input value={form.details} onChange={(e) => setForm({ ...form, details: e.target.value })} /></label>
            <label className="adm-field">Type<select value={form.kind} onChange={(e) => setForm({ ...form, kind: e.target.value })}><option value="BINARY">Binary</option><option value="FUTURE">Future</option></select></label>
            <label className="adm-field">Category<select value={form.category} onChange={(e) => setForm({ ...form, category: e.target.value })}>{CATEGORIES.map((c) => <option key={c}>{c}</option>)}</select></label>
            <label className="adm-field">Runs for (days)<input type="number" min="1" max="14" value={form.days} onChange={(e) => setForm({ ...form, days: e.target.value })} /></label>
            <button type="submit" disabled={form.question.trim().length < 10}>Open vote</button>
          </form>
        </details>
      )}
      <div className="adm-tabs cm-sub">
        {[['OPEN', 'Open'], ['DONE', 'Closed'], ['ALL', 'All']].map(([k, l]) => <button key={k} className={filter === k ? 'on' : ''} onClick={() => setFilter(k)}>{l}</button>)}
      </div>
      {!polls && <p className="adm-muted">Loading…</p>}
      {polls && shown.length === 0 && <p className="adm-muted">No votes here.</p>}
      <div className="cm-polls">
        {shown.map((p) => <PollCard key={p.poll_id} poll={p} writer={writer} act={act} call={call} settings={settings} />)}
      </div>
    </>
  )
}

function PollCard({ poll, writer, act, call, settings }) {
  const [details, setDetails] = useState(null)
  const [outcome, setOutcome] = useState(null)
  const share = poll.total ? Math.round((poll.interested / poll.total) * 100) : 0
  const actions = pollActions(poll)
  // Counts that arrived live flash once; the key on each number replays the flash on every change.
  const recentlyMoved = Boolean(poll.moved_at)
  const showDetails = async () => {
    if (details) { setDetails(null); return }
    try { setDetails(await call(`/admin/v1/polls/${poll.poll_id}/results`)) } catch { /* shown by call */ }
  }
  const record = async (e) => {
    e.preventDefault()
    const body = withAiRun(outcome.kind === 'LISTED' ? { outcome: 'LISTED', ticker: outcome.ticker.trim() } : { outcome: 'DECLINED', note: outcome.note.trim() }, outcome.aiRunId)
    const res = await act(outcome.kind === 'LISTED' ? 'Outcome recorded: listed. Voters were told.' : 'Outcome recorded: not listed.', `/admin/v1/polls/${poll.poll_id}/outcome`, { method: 'POST', body }, ['polls', 'requests', 'announcements'])
    if (res) setOutcome(null)
  }
  return (
    <article className={`adm-card cm-poll ${poll.status === 'OPEN' ? 'open' : 'done'}`}>
      <div className="cm-poll-top">
        <span className="adm-pill">{poll.kind === 'FUTURE' ? 'Future' : 'Binary'}</span>
        <span className="adm-pill">{poll.category}</span>
        {poll.request_id ? <span className="adm-small adm-muted">Request #{poll.request_id}</span> : <span className="adm-small adm-muted">Started by the team</span>}
        <span className="cm-right adm-small">{poll.status === 'OPEN' ? timeLeftLabel(poll.closes_at) : poll.outcome ? (poll.outcome === 'LISTED' ? `Listed · ${poll.listed_ticker}` : 'Not listed') : 'Closed, no outcome yet'}</span>
      </div>
      <h3 className="cm-q">{poll.question}</h3>
      {poll.details ? <p className="adm-small adm-muted cm-tight">{poll.details}</p> : null}
      <div className="cm-bar" aria-label={`${share}% would trade`}>
        <span style={{ width: `${share}%` }} />
      </div>
      <div className="cm-counts">
        <b key={`s${poll.total}`} className={recentlyMoved ? 'cm-flash' : ''}>{share}%</b> would trade
        <span>{poll.interested} I’d trade · {poll.not_interested} not for me · <strong key={`t${poll.total}`} className={recentlyMoved ? 'cm-flash' : ''}>{poll.total}</strong> votes</span>
      </div>
      <div className="cm-actions">
        <button className="adm-ghost" onClick={showDetails}>{details ? 'Hide details' : 'Trade sizes and real traders'}</button>
        {writer && actions.includes('close') && <button className="adm-ghost" onClick={() => act('Vote closed.', `/admin/v1/polls/${poll.poll_id}/close`, { method: 'POST' }, ['polls'])}>Close now</button>}
        {writer && actions.includes('outcome') && !outcome && <>
          <button onClick={() => setOutcome({ kind: 'LISTED', ticker: '', note: '' })}>Listed…</button>
          <button className="adm-ghost" onClick={() => setOutcome({ kind: 'DECLINED', ticker: '', note: '' })}>Not listing…</button>
        </>}
      </div>
      {outcome && (
        <form className="cm-inline" onSubmit={record}>
          {outcome.kind === 'LISTED'
            ? <input autoFocus placeholder="Listed contract ticker, e.g. SX-NIFTY-27MAR-T26000" value={outcome.ticker} onChange={(e) => setOutcome({ ...outcome, ticker: e.target.value })} />
            : <>
                <input autoFocus placeholder="Why not (the requester sees this)" value={outcome.note} onChange={(e) => setOutcome({ ...outcome, note: e.target.value })} />
                <AiButton settings={settings} name="outcomeNote" args={{ poll, call }} onDraft={(d) => setOutcome({ ...outcome, note: d.note || '', aiRunId: d.ai_run_id })} />
              </>}
          <button type="submit" disabled={outcome.kind === 'LISTED' ? !outcome.ticker.trim() : outcome.note.trim().length < 3}>Save</button>
          <button type="button" className="adm-ghost" onClick={() => setOutcome(null)}>Cancel</button>
        </form>
      )}
      {details && (
        <div className="cm-details adm-small">
          <div>{Object.keys(SIZE_LABELS).map((k) => <span key={k}>{SIZE_LABELS[k]} <b>{details.sizes?.[k] ?? 0}</b></span>)}</div>
          <div className="adm-muted">Traded in the last 30 days: {details.traded_last_30_days.voters} of {poll.total} voters ({details.traded_last_30_days.interested} of them would trade this)</div>
          <div className="adm-muted">Opened {dt(poll.opens_at)} · closes {dt(poll.closes_at)}</div>
          {(() => {
            const sig = signalLines(details.signals)
            return sig.lines.length ? (
              <div className="cm-signals">
                {sig.flags.map((f) => <span key={f} className="cm-flag">{f}</span>)}
                {sig.lines.map((l) => <span key={l} className="adm-muted">{l}</span>)}
              </div>
            ) : null
          })()}
        </div>
      )}
    </article>
  )
}

// ---------------------------------------------------------------- requests

function Requests({ requests, writer, act, call, settings }) {
  const [filter, setFilter] = useState('WAITING')
  const [declining, setDeclining] = useState(null)
  const [merging, setMerging] = useState(null)
  const [voting, setVoting] = useState(null)
  const all = requests || []
  const shown = all.filter((r) => {
    if (filter === 'ALL') return true
    if (filter === 'MERGED') return Boolean(r.merged_into)
    if (r.merged_into) return false
    return filter === 'WAITING' ? ['REQUESTED', 'UNDER_REVIEW'].includes(r.status) : r.status === filter
  })
  const byId = Object.fromEntries(all.map((r) => [r.request_id, r]))
  return (
    <>
      <div className="adm-tabs cm-sub">
        {[['WAITING', 'Waiting'], ['IN_VOTE', 'In a vote'], ['LISTED', 'Listed'], ['DECLINED', 'Declined'], ['MERGED', 'Merged'], ['ALL', 'All']].map(([k, l]) => <button key={k} className={filter === k ? 'on' : ''} onClick={() => setFilter(k)}>{l}</button>)}
      </div>
      {!requests && <p className="adm-muted">Loading…</p>}
      <section className="adm-card adm-scroll">
        <table className="adm-table cm-req"><thead><tr><th>Asked</th><th>Trader</th><th>Contract asked for</th><th>Type</th><th>Asked by</th><th>Status</th><th /></tr></thead><tbody>
          {shown.map((r) => (
            <tr key={r.request_id}>
              <td className="adm-small">{dt(r.created_at)}<div className="adm-muted">#{r.request_id}</div></td>
              <td className="adm-small">{r.user_id}</td>
              <td>{r.question}{r.source ? <div className="adm-small adm-muted">Source: {r.source}</div> : null}{r.decline_reason ? <div className="adm-small adm-muted">Reason: {r.decline_reason}</div> : null}</td>
              <td className="adm-small">{r.kind === 'FUTURE' ? 'Future' : 'Binary'} · {r.category}</td>
              <td className="adm-small">{askedBy(r) > 1 ? `${askedBy(r)} traders` : '1 trader'}{r.merged_count ? <div className="adm-muted">{r.merged_count} merged in</div> : null}</td>
              <td className="adm-small">
                <span className="adm-pill">{r.status.replace('_', ' ').toLowerCase()}</span>
                {r.merged_into ? <div className="adm-muted">Merged into #{r.merged_into}{byId[r.merged_into] ? `: ${byId[r.merged_into].question.slice(0, 40)}…` : ''}</div> : null}
                {r.poll && !r.merged_into ? <div className="adm-muted">{r.poll.interested} would trade · {r.poll.not_interested} not</div> : null}
                {r.listed_ticker ? <div className="adm-muted">{r.listed_ticker}</div> : null}
              </td>
              <td className="cm-row-actions">
                {!writer ? null : declining === r.request_id ? (
                  <DeclineForm request={r} call={call} settings={settings} onCancel={() => setDeclining(null)} onSave={async (reason, aiRunId) => {
                    const res = await act('Request declined. The trader was told.', `/admin/v1/requests/${r.request_id}/decline`, { method: 'POST', body: withAiRun({ reason }, aiRunId) }, ['requests'])
                    if (res) setDeclining(null)
                  }} />
                ) : merging === r.request_id ? (
                  <MergeForm targets={mergeTargets(all, r)} onCancel={() => setMerging(null)} onSave={async (into) => {
                    const res = await act(`Merged into #${into}. The trader was told.`, `/admin/v1/requests/${r.request_id}/merge`, { method: 'POST', body: { into } }, ['requests'])
                    if (res) setMerging(null)
                  }} />
                ) : requestActions(r).map((a) => (
                  a === 'review' ? <button key={a} className="adm-ghost" onClick={() => act('Marked under review. The trader was told.', `/admin/v1/requests/${r.request_id}/review`, { method: 'POST' }, ['requests'])}>Review</button>
                    : a === 'vote' ? <button key={a} onClick={() => setVoting(r)}>Open vote…</button>
                      : a === 'merge' ? <button key={a} className="adm-ghost" onClick={() => setMerging(r.request_id)}>Merge…</button>
                        : <button key={a} className="adm-ghost" onClick={() => setDeclining(r.request_id)}>Decline</button>
                ))}
              </td>
            </tr>
          ))}
          {requests && shown.length === 0 && <tr><td colSpan="7" className="adm-muted">No requests here.</td></tr>}
        </tbody></table>
      </section>
      {voting && (
        <VoteDialog request={voting} call={call} settings={settings} onClose={() => setVoting(null)} onOpen={async (form) => {
          const body = withAiRun({ request_id: voting.request_id, question: form.question.trim(), details: form.details.trim(), closes_at: closesAtForDays(form.days) }, form.aiRunId)
          const res = await act('Vote opened. The trader (and anyone merged in) was told.', '/admin/v1/polls', { method: 'POST', body }, ['requests', 'polls'])
          if (res) setVoting(null)
        }} />
      )}
    </>
  )
}

/** Open vote: edit the question and details before the vote starts. */
function VoteDialog({ request, call, settings, onClose, onOpen }) {
  const [form, setForm] = useState(() => voteDialogStart(request))
  const problems = voteDialogProblems(form)
  return (
    <div className="adm-overlay" onClick={onClose}>
      <form className="adm-card adm-dialog cm-vote-dialog" onClick={(e) => e.stopPropagation()} onSubmit={(e) => { e.preventDefault(); if (!problems.length) onOpen(form) }}>
        <div className="adm-row"><h2>Open a vote on request #{request.request_id}</h2><AiButton settings={settings} name="voteQuestion" args={{ request, call }} onDraft={(d) => setForm(voteDialogStart(request, { ...d, days: form.days }))} /></div>
        <p className="adm-small adm-muted">Traders see this question. Asked as: “{request.question}”{askedBy(request) > 1 ? ` (${askedBy(request)} traders)` : ''}.</p>
        <label>Question<input value={form.question} maxLength={300} onChange={(e) => setForm({ ...form, question: e.target.value })} /></label>
        <label>Details (optional)<input value={form.details} maxLength={400} placeholder="Strikes, source, what settles it" onChange={(e) => setForm({ ...form, details: e.target.value })} /></label>
        <label>Runs for (days)<input type="number" min="1" max="14" value={form.days} onChange={(e) => setForm({ ...form, days: e.target.value })} /></label>
        {form.aiRunId ? <p className="adm-small cm-ai-note">Drafted by AI (run {form.aiRunId}). Check it before opening.</p> : null}
        {problems.length ? <p className="adm-small adm-muted">{problems.join(' ')}</p> : null}
        <div className="cm-actions"><button type="submit" disabled={problems.length > 0}>Open vote</button><button type="button" className="adm-ghost" onClick={onClose}>Cancel</button></div>
      </form>
    </div>
  )
}

function MergeForm({ targets, onSave, onCancel }) {
  const [into, setInto] = useState('')
  return (
    <form className="cm-inline" onSubmit={(e) => { e.preventDefault(); if (into) onSave(Number(into)) }}>
      <select value={into} onChange={(e) => setInto(e.target.value)} aria-label="Merge into">
        <option value="">Merge into…</option>
        {targets.map((t) => <option key={t.request_id} value={t.request_id}>#{t.request_id} · {t.question.slice(0, 60)}</option>)}
      </select>
      <button type="submit" disabled={!into}>Merge</button>
      <button type="button" className="adm-ghost" onClick={onCancel}>Cancel</button>
    </form>
  )
}

function DeclineForm({ request, call, settings, onSave, onCancel }) {
  const [reason, setReason] = useState('')
  const [aiRunId, setAiRunId] = useState(null)
  return (
    <form className="cm-inline" onSubmit={(e) => { e.preventDefault(); onSave(reason.trim(), aiRunId) }}>
      <input autoFocus placeholder="Reason (the trader sees it)" value={reason} onChange={(e) => setReason(e.target.value)} />
      <AiButton settings={settings} name="declineReason" args={{ request, call }} onDraft={(d) => { setReason(d.reason || ''); setAiRunId(d.ai_run_id || null) }} />
      <button type="submit" disabled={reason.trim().length < 3}>Decline</button>
      <button type="button" className="adm-ghost" onClick={onCancel}>Cancel</button>
    </form>
  )
}

// ---------------------------------------------------------------- announcements

function Announcements({ items, writer, act, call, settings }) {
  const [form, setForm] = useState(EMPTY_FORM)
  const [editing, setEditing] = useState(null)
  const [scheduleFor, setScheduleFor] = useState({})
  const problems = announcementProblems(form)
  const set = (k) => (e) => setForm({ ...form, [k]: e.target.type === 'checkbox' ? e.target.checked : e.target.value })

  const save = async (e) => {
    e.preventDefault()
    const body = withAiRun(announcementBody(form), form.aiRunId)
    const res = editing
      ? await act('Saved. A published item updates on every panel at once.', `/admin/v1/announcements/${editing}`, { method: 'PATCH', body }, ['announcements'])
      : await act('Draft saved. Publish it when ready.', '/admin/v1/announcements', { method: 'POST', body }, ['announcements'])
    if (res) { setForm(EMPTY_FORM); setEditing(null) }
  }
  const edit = (a) => {
    setEditing(a.announcement_id)
    setForm({
      category: a.category, important: a.severity === 'IMPORTANT', title: a.title, body: a.body,
      linkKind: a.link_kind || '', linkRef: a.link_ref || '', expires: a.expires_at ? a.expires_at.slice(0, 16) : '',
    })
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  return (
    <>
      {writer && (
        <section className="adm-card">
          <div className="adm-row">
            <h2>{editing ? `Edit announcement #${editing}` : 'New announcement'}</h2>
            <AiButton settings={settings} name="announcement" args={{ form, call }} onDraft={(d) => setForm({
              ...form,
              title: d.title ?? form.title, body: d.body ?? form.body, category: d.category ?? form.category,
              important: d.important ?? form.important, aiRunId: d.ai_run_id ?? null,
            })} />
          </div>
          {form.aiRunId ? <p className="adm-small cm-ai-note">Drafted by AI (run {form.aiRunId}). Check it before saving.</p> : null}
          <form className="adm-form" onSubmit={save}>
            <label className="adm-field">Tab<select value={form.category} onChange={set('category')}><option value="UPDATE">Updates</option><option value="LISTING">New listings</option><option value="VOTE">Vote</option></select></label>
            <label className="adm-field cm-span2">Title<input value={form.title} onChange={set('title')} maxLength={120} placeholder="Scheduled maintenance Sunday 02:00–02:30 IST" /></label>
            <label className="adm-field cm-span3">Text<input value={form.body} onChange={set('body')} maxLength={600} placeholder="Order entry pauses for 30 minutes." /></label>
            <label className="adm-field">Link<select value={form.linkKind} onChange={set('linkKind')}><option value="">None</option><option value="MARKET">Contract</option><option value="EVENT">Event</option><option value="SERIES">Series</option><option value="REQUESTS">Requests page</option><option value="URL">Web page</option></select></label>
            {form.linkKind && form.linkKind !== 'REQUESTS' && <label className="adm-field">Link target<input value={form.linkRef} onChange={set('linkRef')} placeholder={form.linkKind === 'URL' ? 'https://' : 'Ticker'} /></label>}
            <label className="adm-field">Stop showing after (optional)<input type="datetime-local" value={form.expires} onChange={set('expires')} /></label>
            <label className="adm-check"><input type="checkbox" checked={form.important} onChange={set('important')} /> Important (gold banner and pop-up for everyone)</label>
            <div className="cm-actions">
              <button type="submit" disabled={problems.length > 0}>{editing ? 'Save changes' : 'Save draft'}</button>
              {editing && <button type="button" className="adm-ghost" onClick={() => { setEditing(null); setForm(EMPTY_FORM) }}>Cancel</button>}
            </div>
          </form>
          {problems.length > 0 && (form.title || form.body) ? <p className="adm-small adm-muted">{problems.join(' ')}</p> : null}
          {form.title.trim().length >= 5 && <Preview form={form} />}
        </section>
      )}
      {!items && <p className="adm-muted">Loading…</p>}
      <section className="adm-card adm-scroll">
        <table className="adm-table"><thead><tr><th>Status</th><th>Tab</th><th>Title</th><th>When</th><th /></tr></thead><tbody>
          {(items || []).map((a) => (
            <tr key={a.announcement_id}>
              <td><span className={`adm-pill cm-st-${a.status.toLowerCase()}`}>{a.status.toLowerCase()}</span>{a.severity === 'IMPORTANT' ? <div className="cm-imp adm-small">Important</div> : null}</td>
              <td className="adm-small">{{ UPDATE: 'Updates', LISTING: 'New listings', VOTE: 'Vote' }[a.category]}{a.source !== 'MANUAL' ? <div className="adm-muted">automatic</div> : null}</td>
              <td>{a.title}<div className="adm-small adm-muted">{a.body}</div></td>
              <td className="adm-small">{a.status === 'SCHEDULED' ? `Goes out ${dt(a.publish_at)}` : a.published_at ? dt(a.published_at) : dt(a.created_at)}{a.edited_at ? <div className="adm-muted">edited</div> : null}</td>
              <td className="cm-row-actions">
                {writer && announcementActions(a).map((k) => {
                  if (k === 'edit') return <button key={k} className="adm-ghost" onClick={() => edit(a)}>Edit</button>
                  if (k === 'publish') return <button key={k} onClick={() => act('Published. It is on every panel now.', `/admin/v1/announcements/${a.announcement_id}/publish`, { method: 'POST' }, ['announcements'])}>Publish now</button>
                  if (k === 'withdraw') return <button key={k} className="adm-ghost" onClick={() => act('Withdrawn. It has left every panel.', `/admin/v1/announcements/${a.announcement_id}/withdraw`, { method: 'POST' }, ['announcements'])}>Withdraw</button>
                  return (
                    <span key={k} className="cm-inline">
                      <input type="datetime-local" value={scheduleFor[a.announcement_id] || ''} onChange={(e) => setScheduleFor({ ...scheduleFor, [a.announcement_id]: e.target.value })} />
                      <button className="adm-ghost" disabled={!scheduleFor[a.announcement_id]} onClick={() => act('Scheduled.', `/admin/v1/announcements/${a.announcement_id}/publish`, { method: 'POST', body: { publish_at: new Date(scheduleFor[a.announcement_id]).toISOString() } }, ['announcements'])}>Schedule</button>
                    </span>
                  )
                })}
              </td>
            </tr>
          ))}
          {items && items.length === 0 && <tr><td colSpan="5" className="adm-muted">No announcements yet.</td></tr>}
        </tbody></table>
      </section>
    </>
  )
}

/** Roughly how the item looks in the trader's notification panel. */
function Preview({ form }) {
  return (
    <div className="cm-preview" aria-label="Preview">
      <span className="adm-small adm-muted">Preview in the trader panel</span>
      <div className={`cm-prev-row${form.important ? ' imp' : ''}`}>
        <i />
        <div>
          <div className="cm-prev-tags">{form.important ? <em className="imp">Important</em> : null}{form.category === 'LISTING' ? <em className="new">New</em> : null}<time>just now</time></div>
          <strong>{form.title.trim()}</strong>
          {form.body.trim() ? <p>{form.body.trim()}</p> : null}
          {form.linkKind ? <span className="cm-prev-open">{form.category === 'LISTING' ? 'Trade' : form.linkKind === 'URL' ? 'Read more' : 'Open'} ›</span> : null}
        </div>
      </div>
    </div>
  )
}
