// Notification centre: the bell in the top bar (on every page), its panel with Updates / New listings /
// Vote / Account tabs, a banner for important unread updates and short-lived toasts for live items.
//
// State lives in useNotificationCenter(), called once in App, so the bell, the banner and the toasts
// share it. Data comes from the REST endpoints in notificationCenter.js and live frames on the WebSocket
// channels `announcements` (public) and `notifications` (signed in). Endpoints the backend does not have
// yet just leave their tab empty. Add ?nc_demo=1 to the URL (or VITE_NOTIFICATIONS_DEMO=1) to see sample data.
import { useEffect, useRef, useState } from 'react'
import { Bell, ChevronRight, Megaphone, Sparkles, ThumbsDown, ThumbsUp, UserRound, Vote, X } from 'lucide-react'
import { SIZE_BUCKETS, TABS, badgeText, sizeBreakdown, timeAgo, timeLeft, voteAction, voteShare } from './notificationCenter'

const TAB_ICON = { updates: Megaphone, listings: Sparkles, votes: Vote, account: UserRound }

/** The bell and its panel. Put it in the top bar so it is on every page. */
export function NotificationBell({ center, onOpenLink, onLogin, onOpenRequests }) {
  const wrapRef = useRef(null)
  const { items, counts, status, signedIn, error, panel, closePanel, pickTab } = center
  const { open, tab } = panel

  const tabs = TABS.filter((t) => !t.private || signedIn)
  const activeTab = tabs.some((t) => t.id === tab) ? tab : 'updates'
  const shown = items.filter((item) => item.tab === activeTab)

  useEffect(() => {
    if (!open) return undefined
    const onKey = (event) => { if (event.key === 'Escape') closePanel() }
    // A click on a pop-up (which can open the panel) does not count as outside.
    const onDown = (event) => {
      if (wrapRef.current?.contains(event.target) || event.target.closest?.('.nc-toasts')) return
      closePanel()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('mousedown', onDown)
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener('mousedown', onDown) }
  }, [open, closePanel])

  const toggle = () => {
    if (open) closePanel()
    else { center.load(); center.openPanel() }
  }

  const openItem = (item) => {
    center.markRead([item])
    if (item.link) { onOpenLink(item.link); closePanel() }
  }

  const onTabKey = (event) => {
    if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return
    const i = tabs.findIndex((t) => t.id === activeTab)
    const next = tabs[(i + (event.key === 'ArrowRight' ? 1 : tabs.length - 1)) % tabs.length]
    pickTab(next.id)
    event.preventDefault()
  }

  const missingFor = { updates: 'announcements', listings: 'announcements', votes: 'polls', account: 'account' }[activeTab]

  return (
    <div className="nc-wrap" ref={wrapRef}>
      <button
        className={`nc-bell${open ? ' on' : ''}`}
        type="button"
        aria-label={counts.total ? `Notifications, ${counts.total} unread` : 'Notifications'}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={toggle}
      >
        <Bell size={17} />
        {counts.total ? <span className="nc-badge">{badgeText(counts.total)}</span> : null}
      </button>

      {open ? (
        <div className="nc-panel" role="dialog" aria-label="Notifications">
          <div className="nc-head">
            <span className="nc-title">Notifications</span>
            <span className="nc-head-actions">
              {activeTab !== 'votes' && shown.some((i) => !i.read) ? (
                <button type="button" className="nc-link" onClick={() => center.markRead(shown)}>Mark all read</button>
              ) : null}
              <button type="button" className="nc-x" aria-label="Close notifications" onClick={closePanel}><X size={15} /></button>
            </span>
          </div>

          <div className="nc-tabs" role="tablist" aria-label="Notification types" onKeyDown={onTabKey}>
            {tabs.map((t) => {
              const Icon = TAB_ICON[t.id]
              const on = t.id === activeTab
              return (
                <button key={t.id} type="button" role="tab" aria-selected={on} tabIndex={on ? 0 : -1} className={on ? 'nc-tab on' : 'nc-tab'} onClick={() => pickTab(t.id)}>
                  <Icon size={13} /><span>{t.label}</span>
                  {counts[t.id] ? <b className="nc-count">{badgeText(counts[t.id])}</b> : null}
                </button>
              )
            })}
          </div>

          {error ? <div className="nc-error" role="alert">{error}<button type="button" onClick={center.clearError} aria-label="Dismiss"><X size={12} /></button></div> : null}

          <div className="nc-list" role="tabpanel">
            {activeTab === 'votes' ? (
              <div className="nc-intro">Contracts other traders asked for. Vote for the ones you would trade — the most wanted get listed.</div>
            ) : null}
            {shown.length ? shown.map((item) => (
              item.source === 'poll'
                ? <PollCard key={item.key} poll={item} signedIn={signedIn} onVote={center.vote} onUnvote={center.unvote} onLogin={onLogin} />
                : <NotificationRow key={item.key} item={item} onOpen={openItem} />
            )) : (
              <div className="nc-empty">
                {status.loading ? 'Loading…' : status.missing[missingFor] && !center.demo
                  ? 'Nothing here yet.'
                  : { updates: 'No platform updates.', listings: 'No new contracts listed lately.', votes: 'No open votes right now.', account: 'No account notifications.' }[activeTab]}
              </div>
            )}
          </div>

          <div className="nc-foot">
            {activeTab === 'votes' || activeTab === 'listings' ? (
              <button type="button" className="nc-foot-btn" onClick={() => { closePanel(); onOpenRequests() }}>
                Want a contract we don’t list? Request it <ChevronRight size={13} />
              </button>
            ) : (
              <span className="nc-foot-note">{signedIn ? 'Live updates on' : 'Log in to see account alerts and vote'}</span>
            )}
          </div>
        </div>
      ) : null}
    </div>
  )
}

function NotificationRow({ item, onOpen }) {
  const strikes = item.meta?.strikes
  return (
    <button type="button" className={`nc-row${item.read ? '' : ' unread'}${item.important ? ' important' : ''}`} onClick={() => onOpen(item)}>
      <span className="nc-dot" aria-hidden="true" />
      <span className="nc-row-main">
        <span className="nc-row-top">
          {item.important ? <em className="nc-tag imp">Important</em> : null}
          {item.tab === 'listings' ? <em className="nc-tag new">New</em> : null}
          {item.tab === 'account' ? <em className="nc-tag">{item.kindLabel}</em> : null}
          <time>{timeAgo(item.at)}</time>
        </span>
        <strong>{item.title}</strong>
        {item.body ? <span className="nc-body">{item.body}</span> : null}
        {item.link ? (
          <span className="nc-open">
            {item.link.kind === 'URL' ? 'Read more' : item.tab === 'listings' ? `Trade${strikes ? ` · ${strikes} strikes` : ''}` : 'Open'}
            <ChevronRight size={12} />
          </span>
        ) : null}
      </span>
    </button>
  )
}

function PollCard({ poll, signedIn, onVote, onUnvote, onLogin }) {
  const [askSize, setAskSize] = useState(false)
  const share = voteShare(poll.results)
  const sizes = sizeBreakdown(poll.results)
  const voted = poll.myVote?.choice
  const open = poll.status === 'OPEN' && timeLeft(poll.closesAt) !== 'Closed'

  // Click a choice to vote or switch; click your current choice again to take the vote back.
  const cast = (choice) => {
    if (!signedIn) { onLogin('login'); return }
    if (voteAction(poll, choice) === 'unvote') {
      onUnvote(poll)
      setAskSize(false)
      return
    }
    onVote(poll, choice)
    setAskSize(choice === 'INTERESTED')
  }

  const outcome = poll.outcome === 'LISTED' ? 'Listed' : poll.outcome === 'DECLINED' ? 'Not listed' : 'Voting closed'

  return (
    <article className={`nc-poll${voted ? ' voted' : ''}`}>
      <div className="nc-row-top">
        <em className="nc-tag">{poll.kind === 'FUTURE' ? 'Future' : 'Binary'}</em>
        {poll.category ? <em className="nc-tag">{poll.category}</em> : null}
        <time>{timeLeft(poll.closesAt)}</time>
      </div>
      <strong className="nc-poll-q">{poll.question || poll.title}</strong>
      {poll.body ? <p className="nc-body">{poll.body}</p> : null}

      {open ? (
        <div className="nc-vote-btns">
          <button type="button" className={`nc-vote yes${voted === 'INTERESTED' ? ' on' : ''}`} aria-pressed={voted === 'INTERESTED'}
            title={voted === 'INTERESTED' ? 'Click again to take your vote back' : undefined} onClick={() => cast('INTERESTED')}>
            <ThumbsUp size={13} /> I’d trade this
          </button>
          <button type="button" className={`nc-vote no${voted === 'NOT_INTERESTED' ? ' on' : ''}`} aria-pressed={voted === 'NOT_INTERESTED'}
            title={voted === 'NOT_INTERESTED' ? 'Click again to take your vote back' : undefined} onClick={() => cast('NOT_INTERESTED')}>
            <ThumbsDown size={13} /> Not for me
          </button>
        </div>
      ) : <div className={`nc-closed${poll.outcome === 'LISTED' ? ' listed' : ''}`}>{outcome}</div>}

      {askSize && voted === 'INTERESTED' ? (
        <div className="nc-size">
          <span>Roughly how much would you trade? <i>(optional)</i></span>
          <div className="nc-size-btns">
            {SIZE_BUCKETS.map((b) => (
              <button key={b.id} type="button" className={poll.myVote?.size === b.id ? 'on' : ''} onClick={() => { onVote(poll, 'INTERESTED', b.id); setAskSize(false) }}>{b.label}</button>
            ))}
          </div>
        </div>
      ) : null}

      {signedIn && share ? (
        <div className="nc-results" aria-label={`${share.interested}% would trade, ${share.total} votes`}>
          <div className="nc-bar"><span style={{ width: `${share.interested}%` }} /></div>
          <div className="nc-results-txt">
            <b>{share.interested}%</b> would trade
            {open ? <em className="nc-live" title="Updates as votes come in">Live</em> : null}
            <span>{share.total} {share.total === 1 ? 'vote' : 'votes'}</span>
          </div>
          {sizes.length ? (
            <div className="nc-sizes">{sizes.map((b) => <span key={b.id}>{b.label} <b>{b.count}</b></span>)}</div>
          ) : null}
          {voted && open ? <div className="nc-hint">Your vote: {voted === 'INTERESTED' ? 'I’d trade this' : 'Not for me'} · click it again to take it back</div> : null}
        </div>
      ) : !signedIn && open ? <div className="nc-hint">Log in to vote and see the results</div> : null}
    </article>
  )
}

/** One-line strip under the top bar for the newest important unread update. */
export function NotificationBanner({ center, onOpenLink }) {
  const item = center.banner
  if (!item) return null
  return (
    <div className="nc-banner" role="status">
      <Megaphone size={14} />
      <b>{item.title}</b>
      {item.body ? <span className="nc-banner-body">{item.body}</span> : null}
      {item.link ? <button type="button" className="nc-link" onClick={() => { center.markRead([item]); onOpenLink(item.link) }}>Open</button> : null}
      <button type="button" className="nc-x" aria-label="Dismiss" onClick={() => center.markRead([item])}><X size={14} /></button>
    </div>
  )
}

/** Toasts for live important updates, new listings and new votes. */
export function NotificationToasts({ center, onOpenLink }) {
  if (!center.toasts.length) return null
  return (
    <div className="nc-toasts" aria-live="polite">
      {center.toasts.map((item) => (
        <div key={item.key} className={`nc-toast${item.important ? ' important' : ''}`}>
          <span className="nc-toast-kind">{item.source === 'poll' ? 'New vote' : item.important ? 'Important' : item.tab === 'listings' ? 'New listing' : 'Update'}</span>
          <strong>{item.title}</strong>
          <span className="nc-toast-actions">
            {item.source === 'poll' ? (
              <button type="button" className="nc-link" onClick={() => { center.dismissToast(item.key); center.openPanel('votes') }}>Vote</button>
            ) : item.link ? (
              <button type="button" className="nc-link" onClick={() => { center.markRead([item]); center.dismissToast(item.key); onOpenLink(item.link) }}>Open</button>
            ) : null}
            <button type="button" className="nc-x" aria-label="Dismiss" onClick={() => center.dismissToast(item.key)}><X size={13} /></button>
          </span>
        </div>
      ))}
    </div>
  )
}
