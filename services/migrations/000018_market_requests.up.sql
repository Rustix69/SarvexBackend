-- Users can ask for a market to be listed. Review and listing happen out of band for now (status is updated by hand).
CREATE TABLE IF NOT EXISTS refdata.market_requests (
    request_id     BIGSERIAL PRIMARY KEY,
    user_id        TEXT        NOT NULL,
    question       TEXT        NOT NULL CHECK (char_length(question) BETWEEN 10 AND 300),
    kind           TEXT        NOT NULL CHECK (kind IN ('BINARY', 'FUTURE')),
    category       TEXT        NOT NULL CHECK (category IN ('Economics', 'Finance', 'Crypto', 'Commodities', 'Climate', 'Geopolitics / Shipping')),
    source         TEXT        CHECK (source IS NULL OR char_length(source) <= 200),
    status         TEXT        NOT NULL DEFAULT 'REQUESTED' CHECK (status IN ('REQUESTED', 'UNDER_REVIEW', 'LISTED', 'DECLINED')),
    decline_reason TEXT,
    listed_ticker  TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_market_requests_user ON refdata.market_requests (user_id, created_at DESC);
