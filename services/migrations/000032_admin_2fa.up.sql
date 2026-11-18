-- Two-factor sign-in for operators (TOTP, RFC 6238) with one-time recovery codes.
-- The secret is stored encrypted (AES-256-GCM, key ADMIN_TOTP_KEY); recovery codes only as SHA-256 hashes.
ALTER TABLE admin.operators
    ADD COLUMN IF NOT EXISTS totp_secret_encrypted BYTEA,
    ADD COLUMN IF NOT EXISTS totp_enabled          BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS totp_last_step        BIGINT  NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS recovery_codes_hash   TEXT[]  NOT NULL DEFAULT '{}';
