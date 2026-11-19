-- The admin order explorer pages through every order newest-first. The existing indexes all lead
-- with a user or a ticker, so an unfiltered page would scan the table.
-- CONCURRENTLY so trading is not blocked while it builds. Apply with psql (not inside a transaction).
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_created ON orders.orders (created_at DESC, order_id DESC);
