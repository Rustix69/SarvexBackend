-- API expansion (see API_EXPANSION_PLAN.md, Phase A).

-- Per-key trading caps. NULL or {} means the key is unrestricted.
ALTER TABLE auth.api_keys ADD COLUMN IF NOT EXISTS limits JSONB;

-- Notional submitted per key per UTC day, for max_daily_notional_micro_usdc.
CREATE TABLE IF NOT EXISTS orders.key_daily_usage (
  api_key_id TEXT NOT NULL,
  usage_date DATE NOT NULL,
  notional_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (notional_micro_usdc >= 0),
  orders_submitted INTEGER NOT NULL DEFAULT 0,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (api_key_id, usage_date)
);

-- Dead man's switch: cancel every working order of a user at fire_at unless refreshed.
CREATE TABLE IF NOT EXISTS gateway.cancel_after (
  user_id TEXT PRIMARY KEY,
  fire_at TIMESTAMPTZ NOT NULL,
  seconds INTEGER NOT NULL CHECK (seconds > 0 AND seconds <= 3600),
  armed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_gateway_cancel_after_fire_at ON gateway.cancel_after(fire_at);

-- One row describing whether the exchange accepts orders. Absent row = active.
CREATE TABLE IF NOT EXISTS gateway.exchange_status (
  id BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (id),
  trading_active BOOLEAN NOT NULL DEFAULT TRUE,
  message TEXT NOT NULL DEFAULT '',
  maintenance_starts_at TIMESTAMPTZ,
  maintenance_ends_at TIMESTAMPTZ,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Time-range reads for public trades, candles and 24h statistics.
-- CONCURRENTLY so a live table is not blocked (same as 000019/000020).
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_ticker_created_at ON orders.fills (ticker, created_at);
