-- Restore the 000027 notify function, then drop the column.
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

ALTER TABLE orders.trigger_orders DROP COLUMN IF EXISTS held_reason;
