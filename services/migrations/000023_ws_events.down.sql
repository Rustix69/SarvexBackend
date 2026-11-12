DROP INDEX CONCURRENTLY IF EXISTS orders.idx_fills_maker_created;
DROP INDEX CONCURRENTLY IF EXISTS orders.idx_fills_taker_created;
DROP INDEX CONCURRENTLY IF EXISTS orders.idx_orders_user_updated;
DROP INDEX CONCURRENTLY IF EXISTS orders.idx_orders_expiring;
DROP TRIGGER IF EXISTS trg_contracts_lifecycle ON refdata.contracts;
DROP FUNCTION IF EXISTS refdata.notify_market_lifecycle();
DROP TRIGGER IF EXISTS trg_orders_notify ON orders.orders;
DROP FUNCTION IF EXISTS orders.notify_order_event();
