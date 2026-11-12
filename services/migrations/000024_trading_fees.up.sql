-- Trading fees (API_EXPANSION_PLAN.md, A1).

-- Where fees are credited. Created here so it has the REVENUE type: ledger-svc would
-- otherwise create an unknown commit destination as a LIABILITY account.
INSERT INTO ledger.accounts (account_code, account_type, currency)
VALUES ('REVENUE:TRADING_FEES', 'REVENUE'::ledger.account_type, 'USDC')
ON CONFLICT (account_code) DO NOTHING;

-- One row per fill leg, zero fees included, so the fee history is complete from the first
-- trade. The ledger cannot hold a zero-amount entry (ledger.entries.amount_micro_usdc > 0),
-- so a zero fee is recorded here and nothing is posted; a non-zero fee is also posted to the
-- ledger, split between the order's hold and cash as stored in this row.
CREATE TABLE IF NOT EXISTS orders.fill_fees (
  fill_id TEXT NOT NULL REFERENCES orders.fills(fill_id),
  party TEXT NOT NULL CHECK (party IN ('maker', 'taker')),
  order_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  ticker TEXT NOT NULL,
  notional_micro_usdc BIGINT NOT NULL CHECK (notional_micro_usdc >= 0),
  fee_bps INTEGER NOT NULL CHECK (fee_bps >= 0),
  fee_micro_usdc BIGINT NOT NULL CHECK (fee_micro_usdc >= 0),
  from_hold_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (from_hold_micro_usdc >= 0),
  from_cash_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (from_cash_micro_usdc >= 0),
  planned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  executed_at TIMESTAMPTZ,
  PRIMARY KEY (fill_id, party),
  CHECK (from_hold_micro_usdc + from_cash_micro_usdc = fee_micro_usdc)
);
CREATE INDEX IF NOT EXISTS idx_fill_fees_user_planned ON orders.fill_fees (user_id, planned_at DESC);
CREATE INDEX IF NOT EXISTS idx_fill_fees_order_pending ON orders.fill_fees (order_id) WHERE executed_at IS NULL;
