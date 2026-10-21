-- Demo reset + catalog trim + cross margin on 5 pairs.
-- RUN ONLY with every service stopped except postgres (see demo_reset.sh). One transaction: any error rolls everything back.
-- Balances are kept: ledger.entries / transactions / accounts are NOT touched, only holds (locked funds) are released.
BEGIN;

-- A. Wipe trading state: orders, fills, positions, margin bookkeeping, holds, settlements.
TRUNCATE orders.fill_posting_outbox, orders.execution_event_outbox, orders.fills, orders.orders,
         position.positions, position.applied_fills,
         risk.applied_fills, risk.margin_orders, risk.margin_positions, risk.event_margin,
         risk.margin_journal, risk.working_orders_summary, risk.margin_shadow_log,
         ledger.hold_operations, ledger.holds,
         settlement.event_settlement_lines, settlement.event_settlement_positions, settlement.event_settlements,
         settlement.settlement_payouts, settlement.settlements;
-- me-core restarts its sequence numbers, so fill-based ledger idempotency keys from the old run must not collide with new ones.
UPDATE ledger.transactions SET idempotency_key = 'archived:' || tx_id || ':' || idempotency_key WHERE idempotency_key ~ '^(fill|trade|exec)';
UPDATE position.consumer_offsets SET last_global_seq = 0, updated_at = now();

-- B. Trim the catalog (11 events). Elections (politics) x5, the unpaired Geopolitics binary, and one pair from each other category.
CREATE TEMP TABLE drop_events(event_ticker text PRIMARY KEY) ON COMMIT DROP;
INSERT INTO drop_events VALUES
  ('XEV-REG-EU-04'),('XEV-REG-IND-10'),('XEV-STD-ELE-01'),('XEV-STD-ELE-02'),('XEV-STD-ELE-03'),  -- Elections
  ('XEV-REG-ME-06'),                                                                              -- Geopolitics, binary without a future
  ('XEV-STD-CLI-02'),('XEV-STD-COM-03'),('XEV-STD-CRY-04'),('XEV-STD-ECO-06'),('XEV-STD-FIN-05'); -- one pair per category
CREATE TEMP TABLE drop_tickers ON COMMIT DROP AS
  SELECT c.ticker FROM refdata.contracts c JOIN drop_events d USING (event_ticker);

DELETE FROM oracle.attestations WHERE event_ticker IN (SELECT event_ticker FROM drop_events);
DELETE FROM oracle.resolutions  WHERE event_ticker IN (SELECT event_ticker FROM drop_events);
DELETE FROM rfq.requests        WHERE ticker IN (SELECT ticker FROM drop_tickers);
DELETE FROM risk.contract_position_limits WHERE ticker IN (SELECT ticker FROM drop_tickers);
DELETE FROM refdata.contract_state_history WHERE ticker IN (SELECT ticker FROM drop_tickers);
DELETE FROM refdata.contracts   WHERE ticker IN (SELECT ticker FROM drop_tickers);
DELETE FROM refdata.events      WHERE event_ticker IN (SELECT event_ticker FROM drop_events);

-- C. Cross margin on 5 pairs, one per category (allowed now: the events have no orders, so the immutability trigger passes).
UPDATE refdata.events SET margin_model = 'PORTFOLIO'
 WHERE event_ticker IN ('XEV-DEMO-XM-01','XEV-STD-FIN-04','XEV-STD-COM-01','XEV-REG-ME-04','XEV-STD-GEO-01');

-- D. Checks. All three must show what the comments say before you COMMIT (the script pauses here).
SELECT 'unpaired events (expect 0 rows)' AS check, e.event_ticker FROM refdata.events e
  JOIN refdata.contracts c USING (event_ticker) GROUP BY e.event_ticker
  HAVING count(*) <> 2 OR count(*) FILTER (WHERE c.kind='BINARY') <> 1 OR count(*) FILTER (WHERE c.kind='SCALAR') <> 1;
SELECT 'PORTFOLIO events (expect 5)' AS check, count(*) FROM refdata.events WHERE margin_model='PORTFOLIO';
SELECT 'events / contracts left' AS check, (SELECT count(*) FROM refdata.events), (SELECT count(*) FROM refdata.contracts);
