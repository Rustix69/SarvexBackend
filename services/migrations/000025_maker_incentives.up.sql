-- Maker incentive payouts (API_EXPANSION_PLAN.md, A1).

-- The exchange's cost of the programme. Created here so it has the EXPENSE type.
INSERT INTO ledger.accounts (account_code, account_type, currency)
VALUES ('EXPENSE:MAKER_INCENTIVES', 'EXPENSE'::ledger.account_type, 'USDC')
ON CONFLICT (account_code) DO NOTHING;

-- One row per maker per UTC day, written before any money moves and reused on a re-run, so
-- a day can never be paid twice or with two different amounts. A zero incentive is recorded
-- too (marked paid, nothing posted), the same way zero fees are.
CREATE TABLE IF NOT EXISTS orders.maker_incentives (
  incentive_date DATE NOT NULL,
  user_id TEXT NOT NULL,
  maker_notional_micro_usdc BIGINT NOT NULL CHECK (maker_notional_micro_usdc >= 0),
  maker_fills BIGINT NOT NULL CHECK (maker_fills >= 0),
  incentive_bps INTEGER NOT NULL CHECK (incentive_bps >= 0),
  incentive_micro_usdc BIGINT NOT NULL CHECK (incentive_micro_usdc >= 0),
  planned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  paid_at TIMESTAMPTZ,
  PRIMARY KEY (incentive_date, user_id)
);
CREATE INDEX IF NOT EXISTS idx_maker_incentives_user ON orders.maker_incentives (user_id, incentive_date DESC);
CREATE INDEX IF NOT EXISTS idx_maker_incentives_unpaid ON orders.maker_incentives (incentive_date) WHERE paid_at IS NULL;
