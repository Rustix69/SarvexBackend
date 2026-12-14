-- Platform announcements (Updates / New listings tabs of the bell) and votes on requested contracts
-- (Vote tab). See the "Announcements and polls — backend implementation plan" doc.
-- Ready for AI drafting: ai_run_id on announcements and polls, merged_into on requests, and
-- translation tables (empty until translations are added). The AI tables themselves come later.
-- Re-runnable: run.sh applies every migration on each start.

CREATE SCHEMA IF NOT EXISTS comms;

-- ---------------------------------------------------------------- announcements

CREATE TABLE IF NOT EXISTS comms.announcements (
  announcement_id BIGSERIAL PRIMARY KEY,
  category        TEXT NOT NULL CHECK (category IN ('UPDATE', 'LISTING', 'VOTE')),
  severity        TEXT NOT NULL DEFAULT 'INFO' CHECK (severity IN ('INFO', 'IMPORTANT')),
  title           TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 5 AND 120),
  -- 600 characters keeps the NOTIFY payload far below Postgres' 8000-byte limit.
  body            TEXT NOT NULL DEFAULT '' CHECK (char_length(body) <= 600),
  link_kind       TEXT CHECK (link_kind IN ('MARKET', 'EVENT', 'SERIES', 'REQUESTS', 'URL')),
  link_ref        TEXT CHECK (link_ref IS NULL OR char_length(link_ref) <= 300),
  meta            JSONB NOT NULL DEFAULT '{}'::jsonb,
  status          TEXT NOT NULL DEFAULT 'DRAFT' CHECK (status IN ('DRAFT', 'SCHEDULED', 'PUBLISHED', 'WITHDRAWN')),
  publish_at      TIMESTAMPTZ,
  published_at    TIMESTAMPTZ,
  expires_at      TIMESTAMPTZ,
  edited_at       TIMESTAMPTZ,
  source          TEXT NOT NULL DEFAULT 'MANUAL' CHECK (source IN ('MANUAL', 'AUTO_LISTING', 'AUTO_POLL')),
  dedupe_key      TEXT UNIQUE,
  created_by      UUID,
  -- The AI run that drafted it (admin.ai_runs, added with the AI module); empty when written by hand.
  ai_run_id       BIGINT,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT announcement_link_complete CHECK ((link_kind IS NULL) = (link_ref IS NULL) OR link_kind = 'REQUESTS'),
  CONSTRAINT announcement_url_https CHECK (link_kind IS DISTINCT FROM 'URL' OR link_ref LIKE 'https://%'),
  CONSTRAINT announcement_scheduled_has_time CHECK (status <> 'SCHEDULED' OR publish_at IS NOT NULL),
  CONSTRAINT announcement_published_has_time CHECK (status <> 'PUBLISHED' OR published_at IS NOT NULL)
);

ALTER TABLE comms.announcements ADD COLUMN IF NOT EXISTS ai_run_id BIGINT;

CREATE INDEX IF NOT EXISTS idx_announcements_published
  ON comms.announcements (announcement_id DESC) WHERE status = 'PUBLISHED';
CREATE INDEX IF NOT EXISTS idx_announcements_category
  ON comms.announcements (category, announcement_id DESC);
CREATE INDEX IF NOT EXISTS idx_announcements_due
  ON comms.announcements (publish_at) WHERE status = 'SCHEDULED';

-- One row per item a trader opened.
CREATE TABLE IF NOT EXISTS comms.announcement_reads (
  user_id         TEXT NOT NULL,
  announcement_id BIGINT NOT NULL REFERENCES comms.announcements (announcement_id) ON DELETE CASCADE,
  read_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, announcement_id)
);

-- "Mark all read" moves one cursor per tab instead of writing a row per item.
CREATE TABLE IF NOT EXISTS comms.announcement_cursors (
  user_id         TEXT NOT NULL,
  category        TEXT NOT NULL CHECK (category IN ('UPDATE', 'LISTING', 'VOTE')),
  read_through_id BIGINT NOT NULL,
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, category)
);

-- ---------------------------------------------------------------- polls

CREATE TABLE IF NOT EXISTS comms.polls (
  poll_id              BIGSERIAL PRIMARY KEY,
  request_id           BIGINT REFERENCES refdata.market_requests (request_id) ON DELETE SET NULL,
  question             TEXT NOT NULL CHECK (char_length(btrim(question)) BETWEEN 10 AND 300),
  details              TEXT NOT NULL DEFAULT '' CHECK (char_length(details) <= 400),
  kind                 TEXT NOT NULL CHECK (kind IN ('BINARY', 'FUTURE')),
  category             TEXT NOT NULL,
  status               TEXT NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'CLOSED', 'CANCELLED')),
  opens_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
  closes_at            TIMESTAMPTZ NOT NULL,
  interested_count     INT NOT NULL DEFAULT 0 CHECK (interested_count >= 0),
  not_interested_count INT NOT NULL DEFAULT 0 CHECK (not_interested_count >= 0),
  outcome              TEXT CHECK (outcome IN ('LISTED', 'DECLINED')),
  outcome_note         TEXT CHECK (outcome_note IS NULL OR char_length(outcome_note) <= 400),
  listed_ticker        TEXT,
  created_by           UUID,
  -- The AI run that drafted the question or the outcome note; empty when written by hand.
  ai_run_id            BIGINT,
  created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT poll_length CHECK (closes_at > opens_at + interval '59 minutes' AND closes_at <= opens_at + interval '14 days 1 minute'),
  CONSTRAINT poll_outcome_closed CHECK (outcome IS NULL OR status = 'CLOSED'),
  CONSTRAINT poll_listed_has_ticker CHECK (outcome IS DISTINCT FROM 'LISTED' OR listed_ticker IS NOT NULL)
);

ALTER TABLE comms.polls ADD COLUMN IF NOT EXISTS ai_run_id BIGINT;

CREATE INDEX IF NOT EXISTS idx_polls_status ON comms.polls (status, closes_at);
-- A request has at most one vote that is still running.
CREATE UNIQUE INDEX IF NOT EXISTS uq_polls_open_request ON comms.polls (request_id) WHERE status = 'OPEN' AND request_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS comms.poll_votes (
  poll_id     BIGINT NOT NULL REFERENCES comms.polls (poll_id) ON DELETE CASCADE,
  user_id     TEXT NOT NULL,
  choice      TEXT NOT NULL CHECK (choice IN ('INTERESTED', 'NOT_INTERESTED')),
  size_bucket TEXT CHECK (size_bucket IN ('LT_100', '100_1K', '1K_10K', 'GT_10K')),
  created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (poll_id, user_id),
  CONSTRAINT vote_size_only_if_interested CHECK (size_bucket IS NULL OR choice = 'INTERESTED')
);

CREATE INDEX IF NOT EXISTS idx_poll_votes_user ON comms.poll_votes (user_id);

-- ---------------------------------------------------------------- requests

ALTER TABLE refdata.market_requests DROP CONSTRAINT IF EXISTS market_requests_status_check;
ALTER TABLE refdata.market_requests ADD CONSTRAINT market_requests_status_check
  CHECK (status IN ('REQUESTED', 'UNDER_REVIEW', 'IN_VOTE', 'LISTED', 'DECLINED'));
ALTER TABLE refdata.market_requests ADD COLUMN IF NOT EXISTS poll_id BIGINT;
-- A merged request follows its main request: same status, same vote, same messages to its trader.
ALTER TABLE refdata.market_requests ADD COLUMN IF NOT EXISTS merged_into BIGINT
  REFERENCES refdata.market_requests (request_id) ON DELETE SET NULL;
DO $$ BEGIN
  ALTER TABLE refdata.market_requests ADD CONSTRAINT market_requests_not_self_merged CHECK (merged_into IS DISTINCT FROM request_id);
EXCEPTION WHEN duplicate_object THEN NULL;
END $$;
CREATE INDEX IF NOT EXISTS idx_market_requests_merged ON refdata.market_requests (merged_into) WHERE merged_into IS NOT NULL;

-- ---------------------------------------------------------------- translations

-- One row per item and language. Only APPROVED rows are ever shown to traders; English lives on the
-- item itself. Empty until translations are added (by hand or by the AI module, then approved).
CREATE TABLE IF NOT EXISTS comms.announcement_translations (
  announcement_id BIGINT NOT NULL REFERENCES comms.announcements (announcement_id) ON DELETE CASCADE,
  lang            TEXT NOT NULL CHECK (lang ~ '^[a-z]{2}$' AND lang <> 'en'),
  title           TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 1 AND 200),
  body            TEXT NOT NULL DEFAULT '' CHECK (char_length(body) <= 1200),
  status          TEXT NOT NULL DEFAULT 'DRAFT' CHECK (status IN ('DRAFT', 'APPROVED')),
  ai_run_id       BIGINT,
  approved_by     UUID,
  approved_at     TIMESTAMPTZ,
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (announcement_id, lang),
  CONSTRAINT announcement_translation_approved CHECK (status <> 'APPROVED' OR approved_at IS NOT NULL)
);

CREATE TABLE IF NOT EXISTS comms.poll_translations (
  poll_id     BIGINT NOT NULL REFERENCES comms.polls (poll_id) ON DELETE CASCADE,
  lang        TEXT NOT NULL CHECK (lang ~ '^[a-z]{2}$' AND lang <> 'en'),
  question    TEXT NOT NULL CHECK (char_length(btrim(question)) BETWEEN 1 AND 400),
  details     TEXT NOT NULL DEFAULT '' CHECK (char_length(details) <= 800),
  status      TEXT NOT NULL DEFAULT 'DRAFT' CHECK (status IN ('DRAFT', 'APPROVED')),
  ai_run_id   BIGINT,
  approved_by UUID,
  approved_at TIMESTAMPTZ,
  updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (poll_id, lang),
  CONSTRAINT poll_translation_approved CHECK (status <> 'APPROVED' OR approved_at IS NOT NULL)
);

-- ---------------------------------------------------------------- vote counts

-- Keeps the two counts on the poll in step with its votes, and tells gw-ws (channel poll_counts),
-- which batches these into one live message per poll every 10 seconds.
CREATE OR REPLACE FUNCTION comms.poll_vote_counts() RETURNS trigger AS $$
DECLARE
  target BIGINT := COALESCE(NEW.poll_id, OLD.poll_id);
  counts RECORD;
BEGIN
  IF TG_OP IN ('UPDATE', 'DELETE') THEN
    UPDATE comms.polls SET
      interested_count     = interested_count     - (OLD.choice = 'INTERESTED')::int,
      not_interested_count = not_interested_count - (OLD.choice = 'NOT_INTERESTED')::int
    WHERE poll_id = OLD.poll_id;
  END IF;
  IF TG_OP IN ('INSERT', 'UPDATE') THEN
    UPDATE comms.polls SET
      interested_count     = interested_count     + (NEW.choice = 'INTERESTED')::int,
      not_interested_count = not_interested_count + (NEW.choice = 'NOT_INTERESTED')::int
    WHERE poll_id = NEW.poll_id;
  END IF;
  SELECT interested_count, not_interested_count INTO counts FROM comms.polls WHERE poll_id = target;
  IF FOUND THEN
    PERFORM pg_notify('poll_counts', json_build_object(
      'poll_id', target,
      'interested', counts.interested_count,
      'not_interested', counts.not_interested_count
    )::text);
  END IF;
  RETURN NULL;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_poll_vote_counts ON comms.poll_votes;
CREATE TRIGGER trg_poll_vote_counts
  AFTER INSERT OR UPDATE OF choice OR DELETE ON comms.poll_votes
  FOR EACH ROW EXECUTE FUNCTION comms.poll_vote_counts();

-- ---------------------------------------------------------------- live messages

-- Channel `announcements`: one JSON message with a `type`, forwarded as-is by gw-ws to subscribers.
CREATE OR REPLACE FUNCTION comms.notify_announcement() RETURNS trigger AS $$
BEGIN
  IF NEW.status = 'PUBLISHED' AND (TG_OP = 'INSERT' OR OLD.status <> 'PUBLISHED' OR
      ROW(NEW.title, NEW.body, NEW.severity, NEW.category, NEW.link_kind, NEW.link_ref, NEW.meta)
        IS DISTINCT FROM ROW(OLD.title, OLD.body, OLD.severity, OLD.category, OLD.link_kind, OLD.link_ref, OLD.meta)) THEN
    PERFORM pg_notify('announcements', json_build_object(
      'type', 'announcement',
      'announcement_id', NEW.announcement_id,
      'category', NEW.category,
      'severity', NEW.severity,
      'title', NEW.title,
      'body', NEW.body,
      'link_kind', NEW.link_kind,
      'link_ref', NEW.link_ref,
      'meta', CASE WHEN length(NEW.meta::text) < 1500 THEN NEW.meta ELSE '{}'::jsonb END,
      'published_at', to_char(NEW.published_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
      'edited', NEW.edited_at IS NOT NULL
    )::text);
  ELSIF TG_OP = 'UPDATE' AND OLD.status = 'PUBLISHED' AND NEW.status = 'WITHDRAWN' THEN
    PERFORM pg_notify('announcements', json_build_object(
      'type', 'announcement_withdrawn',
      'announcement_id', NEW.announcement_id
    )::text);
  END IF;
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_announcements_notify ON comms.announcements;
CREATE TRIGGER trg_announcements_notify
  AFTER INSERT OR UPDATE ON comms.announcements
  FOR EACH ROW EXECUTE FUNCTION comms.notify_announcement();

CREATE OR REPLACE FUNCTION comms.notify_poll() RETURNS trigger AS $$
BEGIN
  IF NEW.status = 'OPEN' AND (TG_OP = 'INSERT' OR OLD.status <> 'OPEN') THEN
    PERFORM pg_notify('announcements', json_build_object(
      'type', 'poll_opened',
      'poll_id', NEW.poll_id,
      'question', NEW.question,
      'details', NEW.details,
      'kind', NEW.kind,
      'category', NEW.category,
      'opens_at', to_char(NEW.opens_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
      'closes_at', to_char(NEW.closes_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
    )::text);
  ELSIF TG_OP = 'UPDATE' AND (NEW.status <> OLD.status OR NEW.outcome IS DISTINCT FROM OLD.outcome) AND NEW.status <> 'OPEN' THEN
    PERFORM pg_notify('announcements', json_build_object(
      'type', 'poll_closed',
      'poll_id', NEW.poll_id,
      'status', NEW.status,
      'outcome', NEW.outcome,
      'listed_ticker', NEW.listed_ticker
    )::text);
  END IF;
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_polls_notify ON comms.polls;
CREATE TRIGGER trg_polls_notify
  AFTER INSERT OR UPDATE OF status, outcome ON comms.polls
  FOR EACH ROW EXECUTE FUNCTION comms.notify_poll();
