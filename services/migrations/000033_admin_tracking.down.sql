DROP TABLE IF EXISTS admin.book_snapshots, admin.web_events, admin.api_errors_daily, admin.ws_sessions_daily, admin.user_usage_daily;
DROP INDEX IF EXISTS auth.idx_auth_audit_type_time;
ALTER TABLE auth.users
    DROP COLUMN IF EXISTS signup_ip, DROP COLUMN IF EXISTS signup_country,
    DROP COLUMN IF EXISTS last_ip, DROP COLUMN IF EXISTS last_country, DROP COLUMN IF EXISTS last_login_at;
