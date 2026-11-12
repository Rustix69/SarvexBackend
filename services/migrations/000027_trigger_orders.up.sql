-- Trigger orders for futures: stop and take-profit (docs/api-expansion/TRIGGER_ORDERS_DESIGN.md).
--
-- A trigger reserves nothing and does not touch the book. The gateway's trigger engine claims a
-- due row, submits an ordinary order through the same path a hand-placed order uses, and records
-- the outcome here.
CREATE TABLE IF NOT EXISTS orders.trigger_orders (
  trigger_id          TEXT PRIMARY KEY,
  user_id             TEXT NOT NULL,
  client_order_id     TEXT NOT NULL,
  ticker              TEXT NOT NULL,
  order_json          JSONB NOT NULL,
  order_type          TEXT NOT NULL CHECK (order_type IN ('STOP_MARKET', 'STOP_LIMIT', 'TAKE_PROFIT', 'TAKE_PROFIT_LIMIT')),
  side                TEXT NOT NULL,
  action              TEXT NOT NULL,
  count               BIGINT NOT NULL CHECK (count > 0),
  price_ticks         BIGINT NOT NULL DEFAULT 0 CHECK (price_ticks >= 0),
  trigger_price_ticks BIGINT NOT NULL CHECK (trigger_price_ticks > 0),
  -- LTE: fires when the last trade price is at or below the trigger; GTE: at or above.
  trigger_direction   TEXT NOT NULL CHECK (trigger_direction IN ('LTE', 'GTE')),
  status              TEXT NOT NULL DEFAULT 'PENDING'
                      CHECK (status IN ('PENDING', 'FIRING', 'FIRED', 'CANCELLED', 'REJECTED', 'EXPIRED')),
  api_key_id          TEXT NOT NULL DEFAULT '',
  key_limits_json     TEXT NOT NULL DEFAULT '',
  fired_order_id      TEXT,
  reject_code         TEXT,
  last_price_ticks    BIGINT,
  created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
  -- A claimed trigger is leased until next_attempt_at: a retry after a transient refusal, or a
  -- claim left behind by a gateway that stopped, is picked up again once the lease lapses.
  next_attempt_at     TIMESTAMPTZ,
  first_claimed_at    TIMESTAMPTZ,
  fired_at            TIMESTAMPTZ,
  expires_at          TIMESTAMPTZ,
  UNIQUE (user_id, client_order_id)
);
CREATE INDEX IF NOT EXISTS idx_trigger_active ON orders.trigger_orders (ticker, created_at) WHERE status IN ('PENDING', 'FIRING');
CREATE INDEX IF NOT EXISTS idx_trigger_user ON orders.trigger_orders (user_id, created_at DESC);

-- Tell WebSocket `orders` subscribers (same channel and shape as order updates). The status is
-- reported as TRIGGER_<status>. The short-lived FIRING state is not announced.
CREATE OR REPLACE FUNCTION orders.notify_trigger_event() RETURNS trigger AS $$
BEGIN
  IF NEW.status = 'FIRING' THEN
    RETURN NEW;
  END IF;
  IF TG_OP = 'UPDATE' AND NEW.status = OLD.status THEN
    RETURN NEW;
  END IF;
  PERFORM pg_notify('order_events', json_build_object(
    'order_id', NEW.trigger_id,
    'client_order_id', NEW.client_order_id,
    'user_id', NEW.user_id,
    'ticker', NEW.ticker,
    'side', NEW.side,
    'action', NEW.action,
    'status', 'TRIGGER_' || NEW.status,
    'previous_status', CASE WHEN TG_OP = 'UPDATE' THEN 'TRIGGER_' || OLD.status ELSE NULL END,
    'price_ticks', NEW.price_ticks,
    'count', NEW.count,
    'filled_count', 0,
    'cancelled_count', 0,
    'expired_count', 0,
    'avg_fill_price_ticks', 0,
    'reject_code', COALESCE(NEW.reject_code, ''),
    'trigger_price_ticks', NEW.trigger_price_ticks,
    'fired_order_id', NEW.fired_order_id,
    'updated_at', to_char(NEW.updated_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  )::text);
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_trigger_orders_notify ON orders.trigger_orders;
CREATE TRIGGER trg_trigger_orders_notify
  AFTER INSERT OR UPDATE ON orders.trigger_orders
  FOR EACH ROW EXECUTE FUNCTION orders.notify_trigger_event();
