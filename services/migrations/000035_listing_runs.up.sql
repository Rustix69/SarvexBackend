-- One row per contract-listing batch (manual form, workbook import, scheduler, market request).
CREATE TABLE IF NOT EXISTS admin.listing_runs (
  run_id            BIGSERIAL PRIMARY KEY,
  source            TEXT        NOT NULL,
  operator_username TEXT        NOT NULL DEFAULT '',
  template_id       BIGINT,
  created           TEXT[]      NOT NULL DEFAULT '{}',
  skipped           JSONB       NOT NULL DEFAULT '[]',
  errors            JSONB       NOT NULL DEFAULT '[]',
  detail            JSONB       NOT NULL DEFAULT '{}',
  created_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_admin_listing_runs_created ON admin.listing_runs (created_at DESC);
