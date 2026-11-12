DROP INDEX CONCURRENTLY IF EXISTS orders.idx_fills_ticker_created_at;
DROP TABLE IF EXISTS gateway.exchange_status;
DROP TABLE IF EXISTS gateway.cancel_after;
DROP TABLE IF EXISTS orders.key_daily_usage;
ALTER TABLE auth.api_keys DROP COLUMN IF EXISTS limits;
