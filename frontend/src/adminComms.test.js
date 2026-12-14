import test from 'node:test'
import assert from 'node:assert/strict'
import {
  parseSse, liveAction, applyCounts, timeLeftLabel, pollActions, requestActions, announcementActions,
  announcementBody, announcementProblems, closesAtForDays, aiActions, aiReady, withAiRun, mergeTargets, voteDialogStart,
  voteDialogProblems, signalLines, askedBy,
} from './adminComms.js'

const NOW = Date.parse('2026-12-08T12:00:00Z')

test('server-sent events are split across chunks', () => {
  let { events, rest } = parseSse('data: {"type":"hello"}\n\n:keep-alive\n\ndata: {"type":"poll_co')
  assert.deepEqual(events, [{ type: 'hello' }])
  ;({ events, rest } = parseSse(`${rest}unts","poll_id":3}\n\ndata: not json\n\n`))
  assert.deepEqual(events, [{ type: 'poll_counts', poll_id: 3 }])
  assert.equal(rest, '')
  assert.deepEqual(parseSse('data:{"a":1}\r\n\r\n').events, [{ a: 1 }])
})

test('live events update counts in place or reload lists', () => {
  assert.equal(liveAction({ type: 'poll_counts' }).kind, 'counts')
  assert.deepEqual(liveAction({ type: 'poll_opened' }).lists, ['polls', 'requests'])
  assert.deepEqual(liveAction({ type: 'announcement_withdrawn' }).lists, ['announcements'])
  assert.equal(liveAction({ type: 'resync' }).lists.length, 3)
  assert.equal(liveAction({ type: 'hello' }).kind, 'none')
})

test('vote counts move live', () => {
  const polls = [{ poll_id: 1, interested: 1, not_interested: 0, total: 1 }, { poll_id: 2, interested: 0, not_interested: 0, total: 0 }]
  const next = applyCounts(polls, { type: 'poll_counts', poll_id: 1, interested: 3, not_interested: 1 }, NOW)
  assert.deepEqual([next[0].interested, next[0].total, next[0].interested_share, next[0].moved_at], [3, 4, 75, NOW])
  assert.equal(next[1], polls[1])
  assert.equal(applyCounts(polls, { type: 'poll_counts', poll_id: 9, interested: 1, not_interested: 0 }), polls, 'unknown poll: same list')
  assert.equal(applyCounts(null, { type: 'poll_counts' }), null)
})

test('time left and buttons', () => {
  assert.equal(timeLeftLabel('2026-12-11T16:00:00Z', NOW), '3d 4h left')
  assert.equal(timeLeftLabel('2026-12-08T17:00:00Z', NOW), '5h left')
  assert.equal(timeLeftLabel('2026-12-08T12:10:00Z', NOW), '10m left')
  assert.equal(timeLeftLabel('2026-12-08T11:00:00Z', NOW), 'ended')
  assert.deepEqual(pollActions({ status: 'OPEN', closes_at: '2026-12-09T00:00:00Z' }, NOW), ['close'])
  assert.deepEqual(pollActions({ status: 'OPEN', closes_at: '2026-12-08T00:00:00Z' }, NOW), ['outcome'])
  assert.deepEqual(pollActions({ status: 'CLOSED', closes_at: '2026-12-08T00:00:00Z', outcome: 'LISTED' }, NOW), [])
  assert.deepEqual(requestActions({ status: 'REQUESTED' }), ['review', 'vote', 'merge', 'decline'])
  assert.deepEqual(requestActions({ status: 'UNDER_REVIEW', merged_into: 4 }), [])
  assert.deepEqual(requestActions({ status: 'IN_VOTE' }), [])
  assert.deepEqual(announcementActions({ status: 'PUBLISHED' }), ['edit', 'withdraw'])
  assert.deepEqual(announcementActions({ status: 'WITHDRAWN' }), [])
})

test('announcement forms', () => {
  const form = { category: 'UPDATE', important: true, title: '  Maintenance Sunday ', body: 'Pause.', linkKind: 'URL', linkRef: 'https://sarvaex.com/status', expires: '' }
  assert.deepEqual(announcementBody(form), {
    category: 'UPDATE', severity: 'IMPORTANT', title: 'Maintenance Sunday', body: 'Pause.',
    link_kind: 'URL', link_ref: 'https://sarvaex.com/status', clear_expiry: true,
  })
  assert.equal(announcementBody({ ...form, linkKind: 'REQUESTS' }).link_ref, undefined)
  assert.equal(announcementBody({ ...form, linkKind: '' }).link_kind, '')
  assert.deepEqual(announcementProblems(form), [])
  assert.equal(announcementProblems({ ...form, title: 'Hi' }).length, 1)
  assert.equal(announcementProblems({ ...form, linkRef: 'http://x' }).length, 1)
  assert.equal(announcementProblems({ ...form, linkKind: 'MARKET', linkRef: ' ' }).length, 1)
  assert.equal(closesAtForDays(7, NOW), '2026-12-15T12:00:00.000Z')
  assert.equal(closesAtForDays(40, NOW), '2026-12-22T12:00:00.000Z')
})

test('AI extension point stays hidden until switched on and filled', () => {
  assert.equal(aiReady({ ai_enabled: true }, 'voteQuestion'), false, 'no AI module yet')
  aiActions.voteQuestion = async () => ({})
  assert.equal(aiReady({ ai_enabled: false }, 'voteQuestion'), false)
  assert.equal(aiReady({ ai_enabled: true }, 'voteQuestion'), true)
  delete aiActions.voteQuestion
  assert.deepEqual(withAiRun({ a: 1 }, 7), { a: 1, ai_run_id: 7 })
  assert.deepEqual(withAiRun({ a: 1 }, null), { a: 1 })
})

test('merging, the vote dialog and warning signals', () => {
  const rows = [
    { request_id: 1, category: 'Finance', status: 'REQUESTED', created_at: '2026-12-01T00:00:00Z' },
    { request_id: 2, category: 'Economics', status: 'IN_VOTE', created_at: '2026-12-05T00:00:00Z' },
    { request_id: 3, category: 'Finance', status: 'UNDER_REVIEW', created_at: '2026-12-03T00:00:00Z' },
    { request_id: 4, category: 'Finance', status: 'REQUESTED', merged_into: 1, created_at: '2026-12-06T00:00:00Z' },
    { request_id: 5, category: 'Finance', status: 'LISTED', created_at: '2026-12-07T00:00:00Z' },
  ]
  assert.deepEqual(mergeTargets(rows, rows[0]).map((r) => r.request_id), [3, 2])
  const start = voteDialogStart({ question: 'Will NIFTY close above 26,000?' })
  assert.deepEqual(start, { question: 'Will NIFTY close above 26,000?', details: '', days: 7, aiRunId: null })
  assert.equal(voteDialogStart({ question: 'x' }, { question: 'Drafted?', ai_run_id: 9 }).aiRunId, 9)
  assert.deepEqual(voteDialogProblems(start), [])
  assert.equal(voteDialogProblems({ ...start, question: 'short' }).length, 1)
  assert.equal(voteDialogProblems({ ...start, days: 30 }).length, 1)
  const sig = signalLines({ voters: 13, new_accounts: 6, new_account_pct: 46, busiest_10_min: 13, busiest_10_min_pct: 100, flags: ['MANY_NEW_ACCOUNTS', 'VOTE_BURST'] })
  assert.equal(sig.lines[0], '6 of 13 voters had accounts under a week old (46%)')
  assert.equal(sig.flags.length, 2)
  assert.deepEqual(signalLines({ voters: 0 }), { lines: [], flags: [] })
  assert.equal(askedBy({ same_count: 2 }), 2)
  assert.equal(askedBy({ asked_by: 3, same_count: 1 }), 3)
})
