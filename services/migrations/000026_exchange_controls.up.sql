-- Exchange mode as a real switch, and the dead man's switch moved next to the orders
-- (API_EXPANSION_DESIGN.md, D13 and D20).
--
-- Both tables are now read and acted on by order-router, so they live in its schema.
ALTER TABLE IF EXISTS gateway.cancel_after SET SCHEMA orders;
ALTER TABLE IF EXISTS gateway.exchange_status SET SCHEMA orders;

-- OPEN: everything works. CANCEL_ONLY: no new orders or amends, cancels allowed.
-- CLOSED: no new orders, amends or cancels.
ALTER TABLE orders.exchange_status
  ADD COLUMN IF NOT EXISTS mode TEXT NOT NULL DEFAULT 'OPEN' CHECK (mode IN ('OPEN', 'CANCEL_ONLY', 'CLOSED')),
  ADD COLUMN IF NOT EXISTS maintenance_mode TEXT NOT NULL DEFAULT 'CANCEL_ONLY' CHECK (maintenance_mode IN ('CANCEL_ONLY', 'CLOSED')),
  ADD COLUMN IF NOT EXISTS updated_by TEXT NOT NULL DEFAULT '';

-- Carry the old informational flag over, then drop it: `mode` is the single source of truth.
DO $$ BEGIN
  IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'orders' AND table_name = 'exchange_status' AND column_name = 'trading_active') THEN
    UPDATE orders.exchange_status SET mode = 'CANCEL_ONLY' WHERE NOT trading_active AND mode = 'OPEN';
    ALTER TABLE orders.exchange_status DROP COLUMN trading_active;
  END IF;
END $$;

ALTER TABLE orders.exchange_status
  DROP CONSTRAINT IF EXISTS exchange_status_window_check,
  ADD CONSTRAINT exchange_status_window_check
    CHECK (maintenance_starts_at IS NULL OR maintenance_ends_at IS NULL OR maintenance_ends_at > maintenance_starts_at);

-- There is always exactly one row.
INSERT INTO orders.exchange_status (id) VALUES (TRUE) ON CONFLICT (id) DO NOTHING;

-- What every service reads: the mode in force right now, with a maintenance window applied.
CREATE OR REPLACE VIEW orders.exchange_status_now AS
SELECT
  CASE WHEN maintenance_starts_at IS NOT NULL AND maintenance_ends_at IS NOT NULL
            AND now() >= maintenance_starts_at AND now() < maintenance_ends_at
       THEN maintenance_mode ELSE mode END AS effective_mode,
  (maintenance_starts_at IS NOT NULL AND maintenance_ends_at IS NOT NULL
   AND now() >= maintenance_starts_at AND now() < maintenance_ends_at) AS in_maintenance,
  mode, maintenance_mode, message, maintenance_starts_at, maintenance_ends_at, updated_at, updated_by
FROM orders.exchange_status
WHERE id;

-- cancel_after.seconds is 0 for a cancel-on-disconnect trigger (fires at once, no heartbeat).
ALTER TABLE orders.cancel_after DROP CONSTRAINT IF EXISTS cancel_after_seconds_check;
ALTER TABLE orders.cancel_after ADD CONSTRAINT cancel_after_seconds_check CHECK (seconds >= 0 AND seconds <= 3600);
ALTER TABLE orders.cancel_after ADD COLUMN IF NOT EXISTS source TEXT NOT NULL DEFAULT 'timer' CHECK (source IN ('timer', 'disconnect'));
