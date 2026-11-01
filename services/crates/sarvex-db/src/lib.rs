use anyhow::{Context, Result};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{env, time::Duration};

pub fn database_url() -> Result<String> {
    env::var("DATABASE_URL")
        .or_else(|_| env::var("POSTGRES_URL"))
        .or_else(|_| {
            let user = env::var("POSTGRES_USER").unwrap_or_else(|_| "sarvex".to_owned());
            let password = env::var("POSTGRES_PASSWORD").unwrap_or_else(|_| "sarvex".to_owned());
            let host = env::var("POSTGRES_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
            let port = env::var("POSTGRES_PORT").unwrap_or_else(|_| "5432".to_owned());
            let db = env::var("POSTGRES_DB").unwrap_or_else(|_| "sarvex".to_owned());
            Ok::<String, std::env::VarError>(format!(
                "postgres://{user}:{password}@{host}:{port}/{db}"
            ))
        })
        .context("database configuration is unavailable")
}

fn env_u64(name: &str, default: u64) -> u64 {
    env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Pool defaults are bounded so a stuck query or an exhausted pool fails fast instead of cascading:
/// DB_MAX_CONNECTIONS (10), DB_ACQUIRE_TIMEOUT_SECS (5), DB_IDLE_TIMEOUT_SECS (300), DB_MAX_LIFETIME_SECS (1800),
/// DB_STATEMENT_TIMEOUT_MS (30000, 0 disables).
pub async fn connect() -> Result<PgPool> {
    let url = database_url()?;
    let statement_timeout_ms = env_u64("DB_STATEMENT_TIMEOUT_MS", 30_000);
    PgPoolOptions::new()
        .max_connections(env_u64("DB_MAX_CONNECTIONS", 10) as u32)
        .acquire_timeout(Duration::from_secs(env_u64("DB_ACQUIRE_TIMEOUT_SECS", 5)))
        .idle_timeout(Duration::from_secs(env_u64("DB_IDLE_TIMEOUT_SECS", 300)))
        .max_lifetime(Duration::from_secs(env_u64("DB_MAX_LIFETIME_SECS", 1800)))
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                if statement_timeout_ms > 0 {
                    sqlx::query(&format!("SET statement_timeout = {statement_timeout_ms}"))
                        .execute(conn)
                        .await?;
                }
                Ok(())
            })
        })
        .connect(&url)
        .await
        .with_context(|| format!("failed to connect to PostgreSQL at {url}"))
}
