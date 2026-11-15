-- Admin panel (admin-svc), ADMIN_PANEL_PLAN.md step 1: operator accounts, an append-only record of
-- what operators did, and settings. Additive only: nothing here changes how orders, fills, the
-- ledger or settlement work. (Numbered 30 because 28 and 29 belong to Phase D.)

CREATE SCHEMA IF NOT EXISTS admin;

-- People who can sign in to the admin panel. Separate from auth.users on purpose: a trader account
-- can never become an operator by accident, and operator sessions are signed with their own secret
-- (ADMIN_JWT_SECRET). Today every operator is an OWNER; OPERATOR and ANALYST are allowed by the
-- schema so roles can be added later without a migration.
CREATE TABLE IF NOT EXISTS admin.operators (
  operator_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  username TEXT NOT NULL,
  username_normalized TEXT NOT NULL UNIQUE,
  display_name TEXT NOT NULL DEFAULT '',
  email TEXT,
  role TEXT NOT NULL CHECK (role IN ('OWNER', 'OPERATOR', 'ANALYST')),
  password_hash TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'DISABLED')),
  failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK (failed_attempts >= 0),
  locked_until TIMESTAMPTZ,
  last_login_at TIMESTAMPTZ,
  password_changed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Append-only record of what operators did (logins included).
CREATE TABLE IF NOT EXISTS admin.audit_log (
  audit_id BIGSERIAL PRIMARY KEY,
  operator_id UUID,
  operator_username TEXT NOT NULL DEFAULT '',
  action TEXT NOT NULL,
  target_type TEXT NOT NULL DEFAULT '',
  target_id TEXT NOT NULL DEFAULT '',
  detail JSONB NOT NULL DEFAULT '{}',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_created ON admin.audit_log (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_audit_target ON admin.audit_log (target_type, target_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_audit_action ON admin.audit_log (action, created_at DESC);

CREATE OR REPLACE FUNCTION admin.reject_audit_mutation() RETURNS trigger AS $$
BEGIN
  RAISE EXCEPTION 'admin.audit_log is append-only';
END
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_admin_audit_no_update ON admin.audit_log;
CREATE TRIGGER trg_admin_audit_no_update BEFORE UPDATE OR DELETE ON admin.audit_log
  FOR EACH ROW EXECUTE FUNCTION admin.reject_audit_mutation();
DROP TRIGGER IF EXISTS trg_admin_audit_no_truncate ON admin.audit_log;
CREATE TRIGGER trg_admin_audit_no_truncate BEFORE TRUNCATE ON admin.audit_log
  FOR EACH STATEMENT EXECUTE FUNCTION admin.reject_audit_mutation();

-- Key/value settings the panel owns.
CREATE TABLE IF NOT EXISTS admin.settings (
  key TEXT PRIMARY KEY,
  value JSONB NOT NULL,
  updated_by TEXT NOT NULL DEFAULT '',
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The dashboard reads fills by time ("last 24 hours") across every market. The existing indexes all
-- lead with a ticker or a user, so a plain time range would scan the whole table.
-- CONCURRENTLY so trading is not blocked while it builds (same as migrations 19, 20, 22, 23).
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_created_at ON orders.fills (created_at);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_auth_users_created_at ON auth.users (created_at);
