-- Remaining hot-path indexes from SCALABILITY_REVIEW 2.7. Idempotent; CONCURRENTLY so a live table is not blocked.
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_ticker_seq ON orders.fills (ticker, global_seq);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_user_status ON orders.orders (user_id, status);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_contracts_event ON refdata.contracts (event_ticker);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_positions_ticker ON position.positions (ticker);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_rfq_requests_open_expiry ON rfq.requests (expires_at) WHERE status = 'OPEN';
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_rfq_quotes_pending_expiry ON rfq.quotes (expires_at) WHERE status = 'PENDING';
