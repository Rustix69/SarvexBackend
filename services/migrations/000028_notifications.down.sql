DROP TRIGGER IF EXISTS trg_account_notifications ON gateway.notifications;
DROP FUNCTION IF EXISTS gateway.notify_account_notification();
DROP TABLE IF EXISTS gateway.notifications;
