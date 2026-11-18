-- Admin panel phase 1: start collecting history now (read by the admin screens later).
-- Retention: book_snapshots 90 days (pruned by admin-svc); web_events and the daily tables are small.

ALTER TABLE auth.users
    ADD COLUMN IF NOT EXISTS signup_ip      INET,
    ADD COLUMN IF NOT EXISTS signup_country TEXT,
    ADD COLUMN IF NOT EXISTS last_ip        INET,
    ADD COLUMN IF NOT EXISTS last_country   TEXT,
    ADD COLUMN IF NOT EXISTS last_login_at  TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_auth_audit_type_time ON auth.audit_events (event_type, created_at DESC);

-- Requests per user per day per credential type (gw-rest flushes every 5 s).
CREATE TABLE IF NOT EXISTS admin.user_usage_daily (
    user_id       TEXT        NOT NULL,
    usage_date    DATE        NOT NULL,
    auth_method   TEXT        NOT NULL CHECK (auth_method IN ('JWT', 'API_KEY', 'DEMO')),
    request_count BIGINT      NOT NULL DEFAULT 0,
    first_seen_at TIMESTAMPTZ NOT NULL,
    last_seen_at  TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, usage_date, auth_method)
);
CREATE INDEX IF NOT EXISTS idx_usage_daily_date ON admin.user_usage_daily (usage_date);

-- WebSocket connections per user per day (gw-ws).
CREATE TABLE IF NOT EXISTS admin.ws_sessions_daily (
    user_id        TEXT   NOT NULL,
    usage_date     DATE   NOT NULL,
    connections    BIGINT NOT NULL DEFAULT 0,
    max_concurrent INT    NOT NULL DEFAULT 0,
    total_seconds  BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, usage_date)
);

-- Refused and failed API calls per caller (a user id, or "ip:<address>" when nobody was signed in).
CREATE TABLE IF NOT EXISTS admin.api_errors_daily (
    subject    TEXT   NOT NULL,
    usage_date DATE   NOT NULL,
    code       TEXT   NOT NULL,
    count      BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (subject, usage_date, code)
);
CREATE INDEX IF NOT EXISTS idx_api_errors_date_code ON admin.api_errors_daily (usage_date, code);

-- Frontend events (page views, ticket opens, ...). No free-text personal data.
CREATE TABLE IF NOT EXISTS admin.web_events (
    id          BIGSERIAL   PRIMARY KEY,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    anon_id     TEXT        NOT NULL,
    user_id     TEXT,
    session_id  TEXT        NOT NULL,
    event       TEXT        NOT NULL,
    path        TEXT,
    ticker      TEXT,
    props       JSONB       NOT NULL DEFAULT '{}',
    country     TEXT,
    user_agent  TEXT
);
CREATE INDEX IF NOT EXISTS idx_web_events_time ON admin.web_events (occurred_at);
CREATE INDEX IF NOT EXISTS idx_web_events_event_time ON admin.web_events (event, occurred_at);
CREATE INDEX IF NOT EXISTS idx_web_events_ticker_time ON admin.web_events (ticker, occurred_at) WHERE ticker IS NOT NULL;

-- Order book depth once a minute per open contract (admin-svc).
CREATE TABLE IF NOT EXISTS admin.book_snapshots (
    ticker         TEXT        NOT NULL,
    taken_at       TIMESTAMPTZ NOT NULL,
    best_bid_ticks INT,
    best_ask_ticks INT,
    bid_depth      BIGINT      NOT NULL DEFAULT 0,
    ask_depth      BIGINT      NOT NULL DEFAULT 0,
    bid_levels     JSONB       NOT NULL DEFAULT '[]',
    ask_levels     JSONB       NOT NULL DEFAULT '[]',
    PRIMARY KEY (ticker, taken_at)
);
CREATE INDEX IF NOT EXISTS idx_book_snapshots_time ON admin.book_snapshots (taken_at);
