DROP TRIGGER IF EXISTS trg_polls_notify ON comms.polls;
DROP TRIGGER IF EXISTS trg_announcements_notify ON comms.announcements;
DROP TRIGGER IF EXISTS trg_poll_vote_counts ON comms.poll_votes;
DROP FUNCTION IF EXISTS comms.notify_poll();
DROP FUNCTION IF EXISTS comms.notify_announcement();
DROP FUNCTION IF EXISTS comms.poll_vote_counts();

DROP TABLE IF EXISTS comms.poll_translations;
DROP TABLE IF EXISTS comms.announcement_translations;

ALTER TABLE refdata.market_requests DROP CONSTRAINT IF EXISTS market_requests_not_self_merged;
DROP INDEX IF EXISTS refdata.idx_market_requests_merged;
ALTER TABLE refdata.market_requests DROP COLUMN IF EXISTS merged_into;
ALTER TABLE refdata.market_requests DROP COLUMN IF EXISTS poll_id;
-- Requests left IN_VOTE go back to UNDER_REVIEW so the old status list still holds.
UPDATE refdata.market_requests SET status = 'UNDER_REVIEW' WHERE status = 'IN_VOTE';
ALTER TABLE refdata.market_requests DROP CONSTRAINT IF EXISTS market_requests_status_check;
ALTER TABLE refdata.market_requests ADD CONSTRAINT market_requests_status_check
  CHECK (status IN ('REQUESTED', 'UNDER_REVIEW', 'LISTED', 'DECLINED'));

DROP TABLE IF EXISTS comms.poll_votes;
DROP TABLE IF EXISTS comms.polls;
DROP TABLE IF EXISTS comms.announcement_cursors;
DROP TABLE IF EXISTS comms.announcement_reads;
DROP TABLE IF EXISTS comms.announcements;
DROP SCHEMA IF EXISTS comms;
