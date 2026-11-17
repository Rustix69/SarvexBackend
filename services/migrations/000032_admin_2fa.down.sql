ALTER TABLE admin.operators
    DROP COLUMN IF EXISTS totp_secret_encrypted,
    DROP COLUMN IF EXISTS totp_enabled,
    DROP COLUMN IF EXISTS totp_last_step,
    DROP COLUMN IF EXISTS recovery_codes_hash;
