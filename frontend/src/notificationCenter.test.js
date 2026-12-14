import test from 'node:test'
import assert from 'node:assert/strict'
import {
  normalizeAnnouncement, normalizePoll, normalizeAccountNotification, frameToItem, mergeItems, sortItems,
  unreadByTab, timeAgo, timeLeft, voteShare, applyVote, badgeText, applyLiveFrame, removeVote, voteAction, sizeBreakdown, readerLang, withLang,
} from './notificationCenter.js'

const NOW = Date.parse('2026-12-08T12:00:00Z')

test('announcements land in the right tab', () => {
  const u = normalizeAnnouncement({ announcement_id: 1, category: 'UPDATE', severity: 'IMPORTANT', title: 'T', published_at: '2026-12-08T11:00:00Z', link_kind: 'market', link_ref: 'SX-A-T1' })
  assert.deepEqual([u.key, u.tab, u.important, u.link.kind, u.read], ['a:1', 'updates', true, 'MARKET', false])
  assert.equal(normalizeAnnouncement({ announcement_id: 2, category: 'LISTING' }).tab, 'listings')
  assert.equal(normalizeAnnouncement({ announcement_id: 3 }).tab, 'updates')
})

test('polls count as read once voted', () => {
  const p = normalizePoll({ poll_id: 7, question: 'Q?', closes_at: '2026-12-15T00:00:00Z', results: { interested: 3, not_interested: 1 } })
  assert.equal(p.read, false)
  assert.equal(p.results.interested, 3)
  const voted = normalizePoll({ poll_id: 7, my_vote: { choice: 'INTERESTED', size_bucket: '1K_10K' } })
  assert.deepEqual([voted.read, voted.myVote.size], [true, '1K_10K'])
})

test('account notifications keep their kind and link', () => {
  const n = normalizeAccountNotification({ notification_id: 9, kind: 'TRIGGER_FIRED', title: 'Stop fired', message: 'm', data: { ticker: 'SX-A-T1' }, created_at: '2026-12-08T10:00:00Z', read_at: null })
  assert.deepEqual([n.key, n.tab, n.kindLabel, n.link.ref, n.read], ['n:9', 'account', 'Stop triggered', 'SX-A-T1', false])
  assert.equal(normalizeAccountNotification({ notification_id: 1, kind: 'CONTRACT_NOTICE' }).important, true)
})

test('live frames become items; others are ignored', () => {
  assert.equal(frameToItem({ type: 'announcement', announcement_id: 4, category: 'LISTING', title: 'x' }).tab, 'listings')
  assert.equal(frameToItem({ type: 'notification', notification_id: 5, kind: 'API_KEY_CREATED' }).tab, 'account')
  assert.equal(frameToItem({ type: 'market_book_delta' }), null)
  assert.equal(frameToItem(null), null)
})

test('merging never un-reads an item and dedupes by key', () => {
  const a = { key: 'a:1', read: true, title: 'old', at: 1 }
  const merged = mergeItems([a], [{ key: 'a:1', read: false, title: 'new', at: 1 }, { key: 'a:2', read: false, at: 2 }])
  assert.equal(merged.length, 2)
  assert.deepEqual([merged[0].title, merged[0].read], ['new', true])
})

test('important unread first, then newest', () => {
  const items = [
    { key: 'a', important: false, read: false, at: 3 },
    { key: 'b', important: true, read: false, at: 1 },
    { key: 'c', important: true, read: true, at: 2 },
  ]
  assert.deepEqual(sortItems(items).map((i) => i.key), ['b', 'a', 'c'])
})

test('unread counts per tab skip read items and closed polls', () => {
  const c = unreadByTab([
    { tab: 'updates', read: false }, { tab: 'updates', read: true }, { tab: 'listings', read: false },
    { tab: 'votes', source: 'poll', status: 'OPEN', read: false }, { tab: 'votes', source: 'poll', status: 'CLOSED', read: false },
    { tab: 'account', read: false },
  ])
  assert.deepEqual(c, { updates: 1, listings: 1, votes: 1, account: 1, total: 4 })
})

test('time labels', () => {
  assert.equal(timeAgo(NOW - 10_000, NOW), 'just now')
  assert.equal(timeAgo(NOW - 5 * 60_000, NOW), '5m')
  assert.equal(timeAgo(NOW - 3 * 3600_000, NOW), '3h')
  assert.equal(timeAgo(NOW - 2 * 86400_000, NOW), '2d')
  assert.match(timeAgo(Date.parse('2026-11-12T12:00:00Z'), NOW), /^\d{1,2} Nov$/)
  assert.match(timeAgo(Date.parse('2025-11-12T12:00:00Z'), NOW), /Nov 2025$/)
  assert.equal(timeLeft(NOW + 3 * 86400_000, NOW), 'Closes in 3d')
  assert.equal(timeLeft(NOW + 5 * 3600_000, NOW), 'Closes in 5h')
  assert.equal(timeLeft(NOW + 30_000, NOW), 'Closes in 1m')
  assert.equal(timeLeft(NOW - 1, NOW), 'Closed')
  assert.equal(timeLeft(null, NOW), '')
})

test('vote shares and optimistic votes', () => {
  assert.deepEqual(voteShare({ interested: 3, notInterested: 1 }), { interested: 75, notInterested: 25, total: 4 })
  assert.deepEqual(voteShare({ interested: 0, notInterested: 0 }), { interested: 0, notInterested: 0, total: 0 })
  assert.equal(voteShare(null), null)
  let p = { myVote: null, results: { interested: 3, notInterested: 1 }, read: false }
  p = applyVote(p, 'INTERESTED')
  assert.deepEqual([p.results.interested, p.results.notInterested, p.read], [4, 1, true])
  p = applyVote(p, 'NOT_INTERESTED')
  assert.deepEqual([p.results.interested, p.results.notInterested], [3, 2])
  p = applyVote(p, 'NOT_INTERESTED', '100_1K')
  assert.deepEqual([p.results.notInterested, p.myVote.size], [2, '100_1K'])
  assert.equal(badgeText(4), '4')
  assert.equal(badgeText(12), '9+')
})

test('live frames: new votes, closed votes, withdrawn items, counts for signed-in only', () => {
  let items = [
    normalizeAnnouncement({ announcement_id: 1, category: 'UPDATE', title: 'Maintenance' }),
    normalizePoll({ poll_id: 5, question: 'Q?', results: { interested: 2, not_interested: 1 }, my_vote: { choice: 'INTERESTED' } }),
  ]
  // A vote opens: it appears at once, unread, with zero counts for signed-in readers.
  items = applyLiveFrame(items, { type: 'poll_opened', poll_id: 9, question: 'New vote?', closes_at: '2026-12-15T00:00:00Z' }, true)
  const opened = items.find((i) => i.key === 'p:9')
  assert.deepEqual([opened.status, opened.read, opened.results.interested], ['OPEN', false, 0])
  assert.equal(applyLiveFrame([], { type: 'poll_opened', poll_id: 9, question: 'x' }, false)[0].results, null, 'no counts when logged out')
  // Counts move live; your own vote is kept.
  items = applyLiveFrame(items, { type: 'poll_counts', poll_id: 5, interested: 40, not_interested: 10, total: 50 }, true)
  const p5 = items.find((i) => i.key === 'p:5')
  assert.deepEqual([p5.results.interested, p5.results.notInterested, p5.myVote.choice], [40, 10, 'INTERESTED'])
  assert.equal(applyLiveFrame(items, { type: 'poll_counts', poll_id: 5, interested: 99, not_interested: 0 }, false), items, 'logged out: ignored')
  assert.equal(applyLiveFrame(items, { type: 'poll_counts', poll_id: 404, interested: 1, not_interested: 0 }, true), items, 'unknown poll: ignored')
  // A vote closes.
  items = applyLiveFrame(items, { type: 'poll_closed', poll_id: 5, status: 'CLOSED', outcome: 'LISTED' }, true)
  assert.deepEqual([items.find((i) => i.key === 'p:5').status, items.find((i) => i.key === 'p:5').outcome], ['CLOSED', 'LISTED'])
  // A withdrawn update disappears.
  items = applyLiveFrame(items, { type: 'announcement_withdrawn', announcement_id: 1 }, true)
  assert.equal(items.some((i) => i.key === 'a:1'), false)
  // An edited copy of a poll keeps your vote.
  items = applyLiveFrame(items, { type: 'poll_opened', poll_id: 9, question: 'New vote, reworded?' }, true)
  assert.equal(items.find((i) => i.key === 'p:9').title, 'New vote, reworded?')
  assert.equal(applyLiveFrame(items, { type: 'ticker' }, true), items)
})

test('new account messages get their own labels and links', () => {
  const listed = normalizeAccountNotification({ notification_id: 3, kind: 'POLL_LISTED', title: 'A contract you voted for is live', data: { ticker: 'SX-A-T1' } })
  assert.deepEqual([listed.kindLabel, listed.link.kind], ['Voted contract live', 'MARKET'])
  const review = normalizeAccountNotification({ notification_id: 4, kind: 'REQUEST_UNDER_REVIEW', title: 'Your request is under review', data: { request_id: 2 } })
  assert.deepEqual([review.kindLabel, review.link.kind], ['Request under review', 'REQUESTS'])
  assert.equal(normalizeAccountNotification({ notification_id: 5, kind: 'REQUEST_DECLINED' }).kindLabel, 'Request declined')
})

test('taking a vote back, and what a click does', () => {
  const poll = normalizePoll({ poll_id: 1, question: 'Q?', my_vote: { choice: 'INTERESTED', size_bucket: 'LT_100' }, results: { interested: 3, not_interested: 1 } })
  assert.equal(voteAction(poll, 'INTERESTED'), 'unvote')
  assert.equal(voteAction(poll, 'NOT_INTERESTED'), 'vote')
  const back = removeVote(poll)
  assert.deepEqual([back.myVote, back.results.interested, back.read], [null, 2, false])
  assert.equal(removeVote(back), back, 'nothing to take back')
  assert.equal(unreadByTab([{ ...back, status: 'OPEN' }]).votes, 1, 'unread again once the vote is gone')
})

test('size breakdown in panel order, empty buckets dropped', () => {
  const rows = sizeBreakdown({ sizes: { GT_10K: 2, LT_100: 5, '100_1K': 0, '1K_10K': 1 } })
  assert.deepEqual(rows.map((r) => [r.id, r.count]), [['LT_100', 5], ['1K_10K', 1], ['GT_10K', 2]])
  assert.deepEqual(sizeBreakdown(null), [])
})

test('reader language and the lang parameter', () => {
  assert.equal(readerLang({ languages: ['hi-IN', 'en'] }), 'hi')
  assert.equal(readerLang({ language: 'ar_AE' }), 'ar')
  assert.equal(readerLang({ language: 'klingon' }), 'en')
  assert.equal(readerLang(null), 'en')
  assert.equal(withLang('/v1/polls?status=open', 'hi'), '/v1/polls?status=open&lang=hi')
  assert.equal(withLang('/v1/announcements/4', 'ar'), '/v1/announcements/4?lang=ar')
  assert.equal(withLang('/v1/polls', 'en'), '/v1/polls')
  assert.equal(normalizeAccountNotification({ notification_id: 9, kind: 'REQUEST_MERGED' }).kindLabel, 'Request combined')
})
