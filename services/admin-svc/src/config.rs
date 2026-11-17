//! Settings read from the environment. The service refuses to start with a missing or short JWT
//! secret rather than run with a guessable one.

use crate::totp::{self, Cidr};
use anyhow::{bail, Result};
use std::env;

pub const MIN_SECRET_BYTES: usize = 32;

#[derive(Debug, Clone)]
pub struct Config {
    /// Signs operator sessions. Must differ from the trader `JWT_SECRET`.
    pub jwt_secret: String,
    pub jwt_ttl_secs: i64,
    /// Browser origins allowed to call the API (never `*`).
    pub cors_origins: Vec<String>,
    /// Creates the first OWNER when no operator exists yet.
    pub bootstrap_username: Option<String>,
    pub bootstrap_password: Option<String>,
    /// Login attempts allowed per client address per minute.
    pub login_per_minute: u32,
    /// AES-256 key (64 hex characters) that protects stored two-factor secrets. Without it nobody can enrol.
    pub totp_key: Option<[u8; 32]>,
    /// Only these networks may reach the admin API. Empty means anyone (the sign-in still applies).
    pub ip_allowlist: Vec<Cidr>,
}

fn non_empty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let jwt_secret = non_empty("ADMIN_JWT_SECRET").unwrap_or_default();
        if jwt_secret.len() < MIN_SECRET_BYTES {
            bail!("ADMIN_JWT_SECRET must be set to at least {MIN_SECRET_BYTES} characters");
        }
        if let Some(trader) = non_empty("JWT_SECRET") {
            if trader == jwt_secret {
                bail!("ADMIN_JWT_SECRET must differ from JWT_SECRET: operator and trader sessions must not be interchangeable");
            }
        }
        let cors_origins = non_empty("ADMIN_CORS_ORIGINS")
            .unwrap_or_else(|| "http://localhost:5173,http://localhost:5174".to_owned())
            .split(',')
            .map(|o| o.trim().trim_end_matches('/').to_owned())
            .filter(|o| !o.is_empty())
            .collect::<Vec<_>>();
        if cors_origins.iter().any(|o| o == "*") {
            bail!("ADMIN_CORS_ORIGINS must list origins explicitly, never *");
        }
        let totp_key = match non_empty("ADMIN_TOTP_KEY") {
            Some(hex) => Some(totp::parse_key(&hex).ok_or_else(|| {
                anyhow::anyhow!("ADMIN_TOTP_KEY must be exactly 64 hex characters (32 bytes)")
            })?),
            None => None,
        };
        let mut ip_allowlist = Vec::new();
        for entry in non_empty("ADMIN_IP_ALLOWLIST")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            ip_allowlist.push(Cidr::parse(entry).ok_or_else(|| {
                anyhow::anyhow!("ADMIN_IP_ALLOWLIST: '{entry}' is not an address or CIDR range")
            })?);
        }
        Ok(Self {
            jwt_secret,
            jwt_ttl_secs: non_empty("ADMIN_JWT_TTL_SECONDS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(28_800),
            cors_origins,
            bootstrap_username: non_empty("ADMIN_BOOTSTRAP_USERNAME"),
            bootstrap_password: non_empty("ADMIN_BOOTSTRAP_PASSWORD"),
            login_per_minute: non_empty("ADMIN_LOGIN_PER_MINUTE")
                .and_then(|v| v.parse().ok())
                .unwrap_or(10),
            totp_key,
            ip_allowlist,
        })
    }

    /// A fixed configuration for tests.
    pub fn for_tests() -> Self {
        Self {
            jwt_secret: "test-secret-test-secret-test-secret-123".to_owned(),
            jwt_ttl_secs: 3_600,
            cors_origins: vec!["http://localhost:5173".to_owned()],
            bootstrap_username: None,
            bootstrap_password: None,
            login_per_minute: 1_000,
            totp_key: Some([7u8; 32]),
            ip_allowlist: Vec::new(),
        }
    }
}
