//! Exchange-wide trading mode: one rule shared by the gateway (first check, friendly error)
//! and the order router (authority).
//!
//! * `OPEN`        – everything works.
//! * `CANCEL_ONLY` – no new orders or amends; users can still cancel. The mode for incidents
//!                   and for most maintenance.
//! * `CLOSED`      – no new orders, amends or cancels. Reads still work.
//!
//! The mode is one row in `orders.exchange_status`. A maintenance window on that row switches
//! to `maintenance_mode` between `maintenance_starts_at` and `maintenance_ends_at` without
//! anyone touching it; `orders.exchange_status_now` is the view everyone reads.
//!
//! System actions are never blocked: the expiry sweeper and the dead man's switch still take
//! orders off the book in any mode.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExchangeMode {
    Open,
    CancelOnly,
    Closed,
}

/// What a caller is trying to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeOp {
    /// Place a new order, a replacement, or amend a resting one.
    NewOrder,
    /// Cancel a resting order.
    Cancel,
}

pub const EXCHANGE_CANCEL_ONLY: &str = "EXCHANGE_CANCEL_ONLY";
pub const EXCHANGE_CLOSED: &str = "EXCHANGE_CLOSED";

impl ExchangeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::CancelOnly => "CANCEL_ONLY",
            Self::Closed => "CLOSED",
        }
    }

    /// Parses a stored or typed mode. Anything unrecognised is an error: a typo must never be
    /// read as OPEN.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_uppercase().replace('-', "_").as_str() {
            "OPEN" => Ok(Self::Open),
            "CANCEL_ONLY" => Ok(Self::CancelOnly),
            "CLOSED" => Ok(Self::Closed),
            other => Err(format!("unknown exchange mode '{other}' (OPEN, CANCEL_ONLY, CLOSED)")),
        }
    }

    pub fn trading_active(self) -> bool {
        self == Self::Open
    }

    /// `Ok` when the operation may proceed, otherwise the stable error code to return.
    pub fn check(self, op: ExchangeOp) -> Result<(), &'static str> {
        match (self, op) {
            (Self::Open, _) | (Self::CancelOnly, ExchangeOp::Cancel) => Ok(()),
            (Self::CancelOnly, ExchangeOp::NewOrder) => Err(EXCHANGE_CANCEL_ONLY),
            (Self::Closed, _) => Err(EXCHANGE_CLOSED),
        }
    }
}

/// Human-readable reason for a refusal, with the operator's message when there is one.
pub fn refusal_message(code: &str, operator_message: &str) -> String {
    let base = if code == EXCHANGE_CLOSED {
        "the exchange is closed; orders cannot be placed or cancelled right now"
    } else {
        "the exchange is in cancel-only mode; new orders are not accepted, cancels are"
    };
    if operator_message.trim().is_empty() {
        base.to_owned()
    } else {
        format!("{base} ({})", operator_message.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_each_mode_allows() {
        assert!(ExchangeMode::Open.check(ExchangeOp::NewOrder).is_ok());
        assert!(ExchangeMode::Open.check(ExchangeOp::Cancel).is_ok());
        assert_eq!(ExchangeMode::CancelOnly.check(ExchangeOp::NewOrder), Err(EXCHANGE_CANCEL_ONLY));
        assert!(ExchangeMode::CancelOnly.check(ExchangeOp::Cancel).is_ok(), "users can always get out in cancel-only");
        assert_eq!(ExchangeMode::Closed.check(ExchangeOp::NewOrder), Err(EXCHANGE_CLOSED));
        assert_eq!(ExchangeMode::Closed.check(ExchangeOp::Cancel), Err(EXCHANGE_CLOSED));
        assert!(ExchangeMode::Open.trading_active());
        assert!(!ExchangeMode::CancelOnly.trading_active() && !ExchangeMode::Closed.trading_active());
    }

    #[test]
    fn parsing_never_guesses_open() {
        assert_eq!(ExchangeMode::parse("open").unwrap(), ExchangeMode::Open);
        assert_eq!(ExchangeMode::parse(" cancel-only ").unwrap(), ExchangeMode::CancelOnly);
        assert_eq!(ExchangeMode::parse("CANCEL_ONLY").unwrap(), ExchangeMode::CancelOnly);
        assert_eq!(ExchangeMode::parse("Closed").unwrap(), ExchangeMode::Closed);
        assert!(ExchangeMode::parse("opne").is_err());
        assert!(ExchangeMode::parse("").is_err());
        assert_eq!(ExchangeMode::CancelOnly.as_str(), "CANCEL_ONLY");
    }

    #[test]
    fn refusal_carries_the_operator_message() {
        assert!(refusal_message(EXCHANGE_CANCEL_ONLY, "").contains("cancel-only"));
        assert!(refusal_message(EXCHANGE_CLOSED, " upgrade until 02:00 UTC ").ends_with("(upgrade until 02:00 UTC)"));
    }
}
