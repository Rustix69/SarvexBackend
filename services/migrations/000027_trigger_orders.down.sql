DROP TRIGGER IF EXISTS trg_trigger_orders_notify ON orders.trigger_orders;
DROP FUNCTION IF EXISTS orders.notify_trigger_event();
DROP TABLE IF EXISTS orders.trigger_orders;
