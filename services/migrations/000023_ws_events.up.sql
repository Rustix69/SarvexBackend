-- WebSocket `orders` and `lifecycle` channels (API_EXPANSION_PLAN.md, Phase B).
--
-- gw-ws LISTENs on two Postgres channels. Triggers are used rather than publishes from the
-- services so that every writer is covered: the router, the expiry sweeper, the pending-order
-- reconciler, and contracts closed by SQL or by the close cron.

CREATE OR REPLACE FUNCTION orders.notify_order_event() RETURNS trigger AS $$
BEGIN
  IF TG_OP = 'UPDATE'
     AND NEW.status = OLD.status
     AND NEW.filled_count = OLD.filled_count
     AND NEW.cancelled_count = OLD.cancelled_count
     AND NEW.expired_count = OLD.expired_count
     AND NEW.price_ticks = OLD.price_ticks
     AND NEW.count = OLD.count THEN
    RETURN NEW;  -- bookkeeping-only update (hold ids, timestamps): nothing a client cares about
  END IF;
  PERFORM pg_notify('order_events', json_build_object(
    'order_id', NEW.order_id,
    'client_order_id', NEW.client_order_id,
    'user_id', NEW.user_id,
    'ticker', NEW.ticker,
    'side', NEW.side,
    'action', NEW.action,
    'status', NEW.status,
    'previous_status', CASE WHEN TG_OP = 'UPDATE' THEN OLD.status ELSE NULL END,
    'price_ticks', NEW.price_ticks,
    'count', NEW.count,
    'filled_count', NEW.filled_count,
    'cancelled_count', NEW.cancelled_count,
    'expired_count', NEW.expired_count,
    'avg_fill_price_ticks', NEW.avg_fill_price_ticks,
    'reject_code', COALESCE(NEW.reject_code, ''),
    'updated_at', to_char(NEW.updated_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  )::text);
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_orders_notify ON orders.orders;
CREATE TRIGGER trg_orders_notify
  AFTER INSERT OR UPDATE ON orders.orders
  FOR EACH ROW EXECUTE FUNCTION orders.notify_order_event();

CREATE OR REPLACE FUNCTION refdata.notify_market_lifecycle() RETURNS trigger AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND NEW.state = OLD.state THEN
    RETURN NEW;
  END IF;
  PERFORM pg_notify('market_lifecycle', json_build_object(
    'ticker', NEW.ticker,
    'event_ticker', NEW.event_ticker,
    'old_state', CASE WHEN TG_OP = 'UPDATE' THEN OLD.state::text ELSE NULL END,
    'new_state', NEW.state::text,
    'close_at', NEW.close_at,
    'ts', to_char(now() AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  )::text);
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_contracts_lifecycle ON refdata.contracts;
CREATE TRIGGER trg_contracts_lifecycle
  AFTER INSERT OR UPDATE OF state ON refdata.contracts
  FOR EACH ROW EXECUTE FUNCTION refdata.notify_market_lifecycle();

-- Indexes on live tables are built CONCURRENTLY so writes are not blocked (same as 000019/000020).

-- Expiry sweeper: find resting orders past their expires_at quickly.
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_expiring
  ON orders.orders (expires_at)
  WHERE expires_at IS NOT NULL AND status IN ('OPEN', 'PARTIAL');

-- Activity feed: newest-first reads per user.
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_user_updated ON orders.orders (user_id, updated_at DESC);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_taker_created ON orders.fills (taker_user_id, created_at DESC);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_maker_created ON orders.fills (maker_user_id, created_at DESC);
