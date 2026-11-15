//! The exchange mode switch and the dead man's switch, enforced where the orders are.
//!
//! **Exchange mode.** `orders.exchange_status` holds the configured mode and an optional
//! maintenance window; `orders.exchange_status_now` is the mode in force. The router reloads
//! it every second into memory, so checking it on the order path costs nothing, and announces
//! every change with `NOTIFY exchange_status` (gw-ws forwards it to subscribers). Operators
//! change it with:
//!
//! ```text
//! order-router exchange-mode show
//! order-router exchange-mode open|cancel-only|closed [--message TEXT] [--by NAME]
//! order-router exchange-mode maintenance --from RFC3339 --to RFC3339 [--during cancel-only|closed] [--message TEXT]
//! order-router exchange-mode clear-maintenance
//! ```
//!
//! **Dead man's switch.** `orders.cancel_after` holds one deadline per user. The router fires
//! lapsed deadlines every second and cancels that user's working orders itself, so the switch
//! works even when the gateway is down. A row is removed only once nothing of the user's is
//! left working; if the engine cannot be reached the row stays and is retried.

use crate::OrderRouterService;
use chrono::{DateTime, Utc};
use sarvex_contracts::sarvex::v1::{order_router_server::OrderRouter, CancelOrderRequest};
use sarvex_domain::exchange::{refusal_message, ExchangeMode, ExchangeOp};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
    time::Duration,
};
use tonic::{Request, Status};

/// gRPC metadata key the router's own jobs set so they are not stopped by the exchange mode.
pub const SYSTEM_METADATA: &str = "x-sarvex-system";

#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeState {
    /// The mode in force now (the maintenance mode inside a window).
    pub mode: ExchangeMode,
    /// The mode configured outside any window.
    pub configured: ExchangeMode,
    pub in_maintenance: bool,
    pub message: String,
    pub maintenance_starts_at: Option<DateTime<Utc>>,
    pub maintenance_ends_at: Option<DateTime<Utc>>,
}

impl Default for ExchangeState {
    fn default() -> Self {
        Self { mode: ExchangeMode::Open, configured: ExchangeMode::Open, in_maintenance: false, message: String::new(), maintenance_starts_at: None, maintenance_ends_at: None }
    }
}

impl ExchangeState {
    /// `Err(Status::unavailable("<CODE>: <message>"))` when the operation is not allowed now.
    pub fn require(&self, op: ExchangeOp) -> Result<(), Status> {
        self.mode.check(op).map_err(|code| Status::unavailable(format!("{code}: {}", refusal_message(code, &self.message))))
    }

    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "type": "exchange_status",
            "mode": self.mode.as_str(),
            "configured_mode": self.configured.as_str(),
            "trading_active": self.mode.trading_active(),
            "in_maintenance": self.in_maintenance,
            "message": self.message,
            "maintenance_starts_at": self.maintenance_starts_at,
            "maintenance_ends_at": self.maintenance_ends_at,
            "ts": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
    }
}

pub type SharedExchange = Arc<RwLock<ExchangeState>>;
pub type ArmedUsers = Arc<RwLock<HashSet<String>>>;

pub async fn load(pool: &PgPool) -> Result<ExchangeState, String> {
    let row = sqlx::query("SELECT effective_mode, mode, in_maintenance, message, maintenance_starts_at, maintenance_ends_at FROM orders.exchange_status_now")
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
    let Some(row) = row else { return Ok(ExchangeState::default()) };
    Ok(ExchangeState {
        mode: ExchangeMode::parse(&row.get::<String, _>("effective_mode"))?,
        configured: ExchangeMode::parse(&row.get::<String, _>("mode"))?,
        in_maintenance: row.get("in_maintenance"),
        message: row.get("message"),
        maintenance_starts_at: row.get("maintenance_starts_at"),
        maintenance_ends_at: row.get("maintenance_ends_at"),
    })
}

/// Keeps the in-memory mode current and announces changes, including a maintenance window
/// starting or ending on its own. A failed read keeps the last known mode.
pub async fn run_watcher(pool: PgPool, shared: SharedExchange) {
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let mut failures = 0u32;
    loop {
        ticker.tick().await;
        match load(&pool).await {
            Ok(fresh) => {
                failures = 0;
                let changed = shared.read().map(|current| *current != fresh).unwrap_or(true);
                if changed {
                    tracing::warn!(mode = fresh.mode.as_str(), in_maintenance = fresh.in_maintenance, message = %fresh.message, "exchange mode changed");
                    let payload = fresh.to_json().to_string();
                    if let Ok(mut current) = shared.write() {
                        *current = fresh;
                    }
                    let _ = sqlx::query("SELECT pg_notify('exchange_status', $1)").bind(payload).execute(&pool).await;
                }
            }
            Err(error) => {
                failures += 1;
                if failures == 1 || failures % 60 == 0 {
                    tracing::warn!(%error, "could not read the exchange mode; keeping the last known one");
                }
            }
        }
    }
}

impl OrderRouterService {
    pub(crate) fn require_exchange(&self, op: ExchangeOp) -> Result<(), Status> {
        match self.exchange.read() {
            Ok(state) => state.require(op),
            Err(_) => Ok(()),
        }
    }

    /// Pushes an armed dead man's switch out again when its owner places an order.
    pub(crate) async fn touch_cancel_after(&self, user_id: &str) {
        let armed = self.armed.read().map(|users| users.contains(user_id)).unwrap_or(false);
        if armed {
            let _ = sqlx::query("UPDATE orders.cancel_after SET fire_at = now() + make_interval(secs => seconds) WHERE user_id = $1 AND source = 'timer' AND fire_at > now()")
                .bind(user_id)
                .execute(&self.pool)
                .await;
        }
    }

    /// Cancels every working order of a user as a system action. Returns `(cancelled, failed)`.
    pub(crate) async fn cancel_all_for_user(&self, user_id: &str) -> Result<(usize, usize), Status> {
        // Pending trigger orders (stops, take-profits) are working orders too: a user who has
        // gone dark must not have one fire later. They are database rows, not engine orders.
        if let Err(error) = sqlx::query("UPDATE orders.trigger_orders SET status = 'CANCELLED', updated_at = now() WHERE user_id = $1 AND status = 'PENDING'")
            .bind(user_id)
            .execute(&self.pool)
            .await
        {
            tracing::warn!(%error, user_id, "could not cancel pending trigger orders");
        }
        let order_ids: Vec<String> = sqlx::query_scalar("SELECT order_id FROM orders.orders WHERE user_id = $1 AND status IN ('OPEN', 'PARTIAL') ORDER BY created_at")
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        let (mut cancelled, mut failed) = (0, 0);
        for order_id in order_ids {
            let mut request = Request::new(CancelOrderRequest { user_id: user_id.to_owned(), order_id, client_order_id: String::new() });
            request.metadata_mut().insert(SYSTEM_METADATA, tonic::metadata::MetadataValue::from_static("1"));
            match OrderRouter::cancel_order(self, request).await {
                // ORDER_TERMINAL means it filled or was cancelled meanwhile: nothing left to do.
                Ok(response) if response.get_ref().reject_code.is_empty() || response.get_ref().reject_code == "ORDER_TERMINAL" => cancelled += 1,
                _ => failed += 1,
            }
        }
        Ok((cancelled, failed))
    }
}

/// Fires lapsed dead man's switches. Rows are locked while they are handled, so two router
/// replicas never work on the same user, and a row is deleted only when every order is off
/// the book; otherwise it stays due and the next tick tries again.
pub async fn run_cancel_after_sweeper(service: OrderRouterService) {
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let mut failures = 0u32;
    loop {
        ticker.tick().await;
        match sweep_cancel_after(&service).await {
            Ok(()) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures == 1 || failures % 60 == 0 {
                    tracing::warn!(%error, "dead man's switch sweep failed; will retry");
                }
            }
        }
    }
}

async fn sweep_cancel_after(service: &OrderRouterService) -> Result<(), String> {
    let armed: Vec<String> = sqlx::query_scalar("SELECT user_id FROM orders.cancel_after").fetch_all(&service.pool).await.map_err(|e| e.to_string())?;
    if let Ok(mut users) = service.armed.write() {
        *users = armed.into_iter().collect();
    }
    let mut tx = service.pool.begin().await.map_err(|e| e.to_string())?;
    let due = sqlx::query("SELECT user_id, source FROM orders.cancel_after WHERE fire_at <= now() ORDER BY fire_at LIMIT 50 FOR UPDATE SKIP LOCKED")
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    for row in due {
        let user_id: String = row.get("user_id");
        let source: String = row.get("source");
        match service.cancel_all_for_user(&user_id).await {
            Ok((cancelled, 0)) => {
                sqlx::query("DELETE FROM orders.cancel_after WHERE user_id = $1").bind(&user_id).execute(&mut *tx).await.map_err(|e| e.to_string())?;
                tracing::warn!(%user_id, %source, cancelled, "dead man's switch fired");
                // Tell the account (best effort: the table may not exist yet while a rollout is in progress).
                let (why, how) = if source == "disconnect" {
                    ("the WebSocket connection dropped", "cancel-on-disconnect")
                } else {
                    ("the deadline passed without a refresh", "cancel-after")
                };
                if let Err(error) = sqlx::query(
                    "INSERT INTO gateway.notifications (user_id, kind, title, message, data) VALUES ($1, 'CANCEL_AFTER_FIRED', $2, $3, $4)",
                )
                .bind(&user_id)
                .bind("Dead man's switch fired")
                .bind(format!("{cancelled} working order(s) and pending trigger(s) were cancelled because {why}."))
                .bind(serde_json::json!({"cancelled": cancelled, "source": source, "switch": how}))
                .execute(&service.pool)
                .await
                {
                    tracing::warn!(%error, "could not record the dead man's switch notification");
                }
            }
            Ok((cancelled, failed)) => tracing::warn!(%user_id, %source, cancelled, failed, "dead man's switch fired but some orders are still working; retrying"),
            Err(error) => tracing::warn!(%user_id, error = %error.message(), "dead man's switch could not list orders; retrying"),
        }
    }
    tx.commit().await.map_err(|e| e.to_string())
}

// ---- operator CLI ---------------------------------------------------------------------

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find(|pair| pair[0] == name).map(|pair| pair[1].as_str())
}

fn parse_time(value: &str, name: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(value).map(|t| t.with_timezone(&Utc)).map_err(|_| format!("{name} must be RFC 3339, e.g. 2026-11-15T02:00:00Z"))
}

/// What an `exchange-mode` command asks for.
#[derive(Debug, PartialEq)]
pub enum Command {
    Show,
    Set { mode: ExchangeMode, message: Option<String> },
    Maintenance { from: DateTime<Utc>, to: DateTime<Utc>, during: ExchangeMode, message: Option<String> },
    ClearMaintenance,
}

/// Parses the words after `exchange-mode`.
pub fn parse_command(args: &[String]) -> Result<Command, String> {
    let message = flag(args, "--message").map(str::to_owned);
    match args.first().map(String::as_str) {
        None | Some("show") => Ok(Command::Show),
        Some("clear-maintenance") => Ok(Command::ClearMaintenance),
        Some("maintenance") => {
            let from = parse_time(flag(args, "--from").ok_or("--from is required")?, "--from")?;
            let to = parse_time(flag(args, "--to").ok_or("--to is required")?, "--to")?;
            if to <= from {
                return Err("--to must be after --from".to_owned());
            }
            let during = ExchangeMode::parse(flag(args, "--during").unwrap_or("cancel-only"))?;
            if during == ExchangeMode::Open {
                return Err("--during must be cancel-only or closed".to_owned());
            }
            Ok(Command::Maintenance { from, to, during, message })
        }
        Some(word) => Ok(Command::Set { mode: ExchangeMode::parse(word)?, message }),
    }
}

pub async fn run_command(pool: &PgPool, args: &[String]) -> Result<(), String> {
    let by = flag(args, "--by").unwrap_or("cli").to_owned();
    match parse_command(args)? {
        Command::Show => {}
        Command::Set { mode, message } => {
            sqlx::query("UPDATE orders.exchange_status SET mode = $1, message = COALESCE($2, CASE WHEN $1 = 'OPEN' THEN '' ELSE message END), updated_at = now(), updated_by = $3 WHERE id")
                .bind(mode.as_str())
                .bind(message)
                .bind(&by)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        Command::Maintenance { from, to, during, message } => {
            sqlx::query("UPDATE orders.exchange_status SET maintenance_starts_at = $1, maintenance_ends_at = $2, maintenance_mode = $3, message = COALESCE($4, message), updated_at = now(), updated_by = $5 WHERE id")
                .bind(from)
                .bind(to)
                .bind(during.as_str())
                .bind(message)
                .bind(&by)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        Command::ClearMaintenance => {
            sqlx::query("UPDATE orders.exchange_status SET maintenance_starts_at = NULL, maintenance_ends_at = NULL, updated_at = now(), updated_by = $1 WHERE id")
                .bind(&by)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    let state = load(pool).await?;
    println!("exchange mode now : {}{}", state.mode.as_str(), if state.in_maintenance { " (maintenance window in force)" } else { "" });
    println!("configured mode   : {}", state.configured.as_str());
    println!("message           : {}", if state.message.is_empty() { "-" } else { &state.message });
    match (state.maintenance_starts_at, state.maintenance_ends_at) {
        (Some(from), Some(to)) => println!("maintenance window: {from} to {to}"),
        _ => println!("maintenance window: none"),
    }
    println!("running routers pick this up within one second.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn mode_gates_orders_and_cancels() {
        let mut state = ExchangeState::default();
        assert!(state.require(ExchangeOp::NewOrder).is_ok());
        state.mode = ExchangeMode::CancelOnly;
        state.message = "matching engine upgrade".into();
        let refused = state.require(ExchangeOp::NewOrder).unwrap_err();
        assert_eq!(refused.code(), tonic::Code::Unavailable);
        assert!(refused.message().starts_with("EXCHANGE_CANCEL_ONLY: "));
        assert!(refused.message().contains("matching engine upgrade"));
        assert!(state.require(ExchangeOp::Cancel).is_ok());
        state.mode = ExchangeMode::Closed;
        assert!(state.require(ExchangeOp::Cancel).unwrap_err().message().starts_with("EXCHANGE_CLOSED: "));
        let frame = state.to_json();
        assert_eq!(frame["mode"], "CLOSED");
        assert_eq!(frame["trading_active"], false);
    }

    #[test]
    fn cli_commands() {
        assert_eq!(parse_command(&[]).unwrap(), Command::Show);
        assert_eq!(parse_command(&words("show")).unwrap(), Command::Show);
        assert_eq!(parse_command(&words("cancel-only")).unwrap(), Command::Set { mode: ExchangeMode::CancelOnly, message: None });
        assert_eq!(parse_command(&words("closed --message upgrade")).unwrap(), Command::Set { mode: ExchangeMode::Closed, message: Some("upgrade".into()) });
        assert_eq!(parse_command(&words("open")).unwrap(), Command::Set { mode: ExchangeMode::Open, message: None });
        assert!(parse_command(&words("opne")).is_err(), "a typo is refused, never read as open");
        assert_eq!(parse_command(&words("clear-maintenance")).unwrap(), Command::ClearMaintenance);
        let window = parse_command(&words("maintenance --from 2026-11-15T02:00:00Z --to 2026-11-15T03:00:00Z")).unwrap();
        assert!(matches!(window, Command::Maintenance { during: ExchangeMode::CancelOnly, .. }), "cancel-only is the default during maintenance");
        assert!(matches!(parse_command(&words("maintenance --from 2026-11-15T02:00:00Z --to 2026-11-15T03:00:00Z --during closed")).unwrap(), Command::Maintenance { during: ExchangeMode::Closed, .. }));
        assert!(parse_command(&words("maintenance --from 2026-11-15T03:00:00Z --to 2026-11-15T02:00:00Z")).is_err());
        assert!(parse_command(&words("maintenance --from 2026-11-15T02:00:00Z")).is_err());
        assert!(parse_command(&words("maintenance --from 2026-11-15T02:00:00Z --to 2026-11-15T03:00:00Z --during open")).is_err());
    }
}
