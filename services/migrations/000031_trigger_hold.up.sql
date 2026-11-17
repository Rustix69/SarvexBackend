-- Trigger orders crossed while the exchange is halted are held, not rejected
-- (docs/api-expansion/FIXES_2026-11-16.md, fix 2).
--
-- A held trigger is PENDING with `held_reason` set (e.g. EXCHANGE_CANCEL_ONLY): it has already been
-- crossed and fires on the first engine pass after trading resumes, whatever the price is then.
-- While held it can be cancelled, expires, and is cancelled by the dead man's switch exactly like
-- any pending trigger. Adding a nullable column is instant and does not rewrite the table.
ALTER TABLE orders.trigger_orders ADD COLUMN IF NOT EXISTS held_reason TEXT;

-- WebSocket `orders` frames for triggers also carry `held_reason`.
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
    'held_reason', NEW.held_reason,
    'updated_at', to_char(NEW.updated_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  )::text);
  RETURN NEW;
END
$$ LANGUAGE plpgsql;
