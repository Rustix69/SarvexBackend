-- Account notifications (docs/api-expansion/PHASE_D_DESIGN.md): things that happened to an account
-- that it did not directly ask for in that moment: a stop firing, the dead man's switch cancelling
-- orders, limits being tightened, an API key being created or revoked.
CREATE TABLE IF NOT EXISTS gateway.notifications (
  notification_id BIGSERIAL PRIMARY KEY,
  user_id         TEXT NOT NULL,
  kind            TEXT NOT NULL,
  title           TEXT NOT NULL,
  message         TEXT NOT NULL DEFAULT '',
  data            JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  read_at         TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_notifications_user ON gateway.notifications (user_id, notification_id DESC);
CREATE INDEX IF NOT EXISTS idx_notifications_unread ON gateway.notifications (user_id, notification_id DESC) WHERE read_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_notifications_created ON gateway.notifications (created_at);

-- Tell WebSocket `notifications` subscribers. Postgres limits a NOTIFY payload to 8000 bytes, so a
-- large `data` document is left out of the push (the REST list still has it).
CREATE OR REPLACE FUNCTION gateway.notify_account_notification() RETURNS trigger AS $$
BEGIN
  PERFORM pg_notify('account_notifications', json_build_object(
    'notification_id', NEW.notification_id,
    'user_id', NEW.user_id,
    'kind', NEW.kind,
    'title', NEW.title,
    'message', NEW.message,
    'data', CASE WHEN length(NEW.data::text) < 4000 THEN NEW.data ELSE NULL END,
    'created_at', to_char(NEW.created_at AT TIME ZONE 'utc', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  )::text);
  RETURN NEW;
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_account_notifications ON gateway.notifications;
CREATE TRIGGER trg_account_notifications
  AFTER INSERT ON gateway.notifications
  FOR EACH ROW EXECUTE FUNCTION gateway.notify_account_notification();
