-- Binary close proceeds: every fill leg is split, at posting time, into the
-- part that closes the user's position and the part that opens. Opening costs
-- money into the market's escrow; closing is paid out of it.

-- Position lookups at posting time and in risk-svc read a user's legs in one
-- market up to a sequence number.
CREATE INDEX IF NOT EXISTS idx_fills_maker_user_ticker_seq
  ON orders.fills (maker_user_id, ticker, global_seq);
CREATE INDEX IF NOT EXISTS idx_fills_taker_user_ticker_seq
  ON orders.fills (taker_user_id, ticker, global_seq);

-- One row per fill leg, written before any money moves and reused on retry,
-- so a retried posting always sends the same amounts under the same keys.
CREATE TABLE IF NOT EXISTS orders.fill_postings (
  fill_id TEXT NOT NULL REFERENCES orders.fills(fill_id),
  party TEXT NOT NULL CHECK (party IN ('maker', 'taker')),
  order_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  ticker TEXT NOT NULL,
  -- The user's net position (YES/LONG positive) just before this leg.
  position_before BIGINT NOT NULL,
  opening_count BIGINT NOT NULL CHECK (opening_count >= 0),
  closing_count BIGINT NOT NULL CHECK (closing_count >= 0),
  -- Opening cost taken from the order's hold, and any shortfall taken from
  -- cash when the order reserved less than it opened.
  hold_commit_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (hold_commit_micro_usdc >= 0),
  cash_debit_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (cash_debit_micro_usdc >= 0),
  -- Paid to the user for the closing part.
  proceeds_micro_usdc BIGINT NOT NULL DEFAULT 0 CHECK (proceeds_micro_usdc >= 0),
  planned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  executed_at TIMESTAMPTZ,
  PRIMARY KEY (fill_id, party)
);

CREATE INDEX IF NOT EXISTS idx_fill_postings_order ON orders.fill_postings (order_id);
