-- "Which RFQs have I quoted?" (GET /v1/rfqs?role=maker) looks quotes up by maker.
CREATE INDEX IF NOT EXISTS idx_rfq_quotes_maker ON rfq.quotes (maker_user_id, rfq_id);
