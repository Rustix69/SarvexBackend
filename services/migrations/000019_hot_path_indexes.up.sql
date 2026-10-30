-- Indexes added by hand in production to stop full scans: the risk-svc order reconciler looks fills up by maker/taker order id,
-- and the order-router pending-orders reconciler filters on status and updated_at. Idempotent.
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_maker_order ON orders.fills (maker_order_id);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_taker_order ON orders.fills (taker_order_id);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_pending_updated ON orders.orders (updated_at) WHERE status = 'PENDING';
