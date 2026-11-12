//! Per-API-key trading caps. One rule, evaluated twice: `gw-rest` rejects first with a clear
//! error, `order-router` re-checks as the authority so no internal path can route around a cap.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyLimits {
    /// Refuse every order, cancel-and-replace and other mutation.
    pub read_only: bool,
    /// Largest notional of a single order, in micro-USDC.
    pub max_order_notional_micro_usdc: Option<i64>,
    /// Largest `count` of a single order.
    pub max_order_count: Option<i64>,
    /// Total order notional this key may submit per UTC day.
    pub max_daily_notional_micro_usdc: Option<i64>,
    /// If non-empty, the only tickers this key may trade.
    pub allowed_tickers: Vec<String>,
    /// If non-empty, the only events this key may trade.
    pub allowed_event_tickers: Vec<String>,
    /// If non-empty, the only client IPs (exact match) this key may be used from.
    pub ip_allowlist: Vec<String>,
}

impl KeyLimits {
    pub fn is_unrestricted(&self) -> bool {
        self == &Self::default()
    }

    /// Parse the JSON stored in `auth.api_keys.limits` / carried in `SubmitOrderRequest`.
    /// Empty or `null` means no limits; malformed JSON is an error (fail closed).
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "null" || trimmed == "{}" {
            return Ok(Self::default());
        }
        let limits: Self = serde_json::from_str(trimmed).map_err(|e| format!("invalid key limits: {e}"))?;
        limits.validate()?;
        Ok(limits)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned())
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("max_order_notional_micro_usdc", self.max_order_notional_micro_usdc),
            ("max_order_count", self.max_order_count),
            ("max_daily_notional_micro_usdc", self.max_daily_notional_micro_usdc),
        ] {
            if value.is_some_and(|v| v <= 0) {
                return Err(format!("{name} must be positive"));
            }
        }
        if self.allowed_tickers.len() > 200 || self.allowed_event_tickers.len() > 200 || self.ip_allowlist.len() > 50 {
            return Err("too many entries in a limits list".to_owned());
        }
        Ok(())
    }

    /// True when `self` permits nothing that `parent` forbids, so a restricted key cannot
    /// mint a less restricted one.
    pub fn is_within(&self, parent: &Self) -> bool {
        fn cap_ok(child: Option<i64>, parent: Option<i64>) -> bool {
            match (child, parent) {
                (_, None) => true,
                (Some(c), Some(p)) => c <= p,
                (None, Some(_)) => false,
            }
        }
        fn list_ok(child: &[String], parent: &[String]) -> bool {
            parent.is_empty() || (!child.is_empty() && child.iter().all(|c| parent.iter().any(|p| p.eq_ignore_ascii_case(c))))
        }
        (self.read_only || !parent.read_only)
            && cap_ok(self.max_order_notional_micro_usdc, parent.max_order_notional_micro_usdc)
            && cap_ok(self.max_order_count, parent.max_order_count)
            && cap_ok(self.max_daily_notional_micro_usdc, parent.max_daily_notional_micro_usdc)
            && list_ok(&self.allowed_tickers, &parent.allowed_tickers)
            && list_ok(&self.allowed_event_tickers, &parent.allowed_event_tickers)
            && list_ok(&self.ip_allowlist, &parent.ip_allowlist)
    }
}

/// What the guard needs to know about one order.
#[derive(Debug, Clone, Copy)]
pub struct OrderContext<'a> {
    pub ticker: &'a str,
    pub event_ticker: &'a str,
    pub count: i64,
    /// Notional of this order in micro-USDC (see `fees::trade_notional_micro`).
    pub notional_micro_usdc: i64,
    /// Notional this key has already submitted today (0 when not tracked by the caller).
    pub daily_notional_used_micro_usdc: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardViolation {
    /// Name of the limit that was hit, e.g. `max_order_count`.
    pub limit: &'static str,
    pub message: String,
}

pub const KEY_LIMIT_EXCEEDED: &str = "KEY_LIMIT_EXCEEDED";

/// The rule. Returns the first limit the order violates.
pub fn check_order(limits: &KeyLimits, order: &OrderContext<'_>) -> Result<(), GuardViolation> {
    if limits.read_only {
        return Err(violation("read_only", "this API key is read-only".to_owned()));
    }
    if !limits.allowed_tickers.is_empty() && !limits.allowed_tickers.iter().any(|t| t.eq_ignore_ascii_case(order.ticker)) {
        return Err(violation("allowed_tickers", format!("this API key may not trade {}", order.ticker)));
    }
    if !limits.allowed_event_tickers.is_empty() && !limits.allowed_event_tickers.iter().any(|t| t.eq_ignore_ascii_case(order.event_ticker)) {
        return Err(violation("allowed_event_tickers", format!("this API key may not trade event {}", order.event_ticker)));
    }
    match limits.max_order_count {
        Some(max) if order.count > max => {
            return Err(violation("max_order_count", format!("order count {} exceeds this key's limit of {max}", order.count)));
        }
        _ => {}
    }
    match limits.max_order_notional_micro_usdc {
        Some(max) if order.notional_micro_usdc > max => {
            return Err(violation(
                "max_order_notional_micro_usdc",
                format!("order notional {} micro-USDC exceeds this key's limit of {max}", order.notional_micro_usdc),
            ));
        }
        _ => {}
    }
    match limits.max_daily_notional_micro_usdc {
        Some(max) if order.daily_notional_used_micro_usdc.saturating_add(order.notional_micro_usdc) > max => {
            return Err(violation(
                "max_daily_notional_micro_usdc",
                format!("this order would take the key's daily notional past its limit of {max} micro-USDC"),
            ));
        }
        _ => {}
    }
    Ok(())
}

/// Mutations other than orders (cancel, amend, deposits) only need the read-only check.
pub fn check_mutation(limits: &KeyLimits) -> Result<(), GuardViolation> {
    if limits.read_only {
        return Err(violation("read_only", "this API key is read-only".to_owned()));
    }
    Ok(())
}

/// IP allow-list check; an empty list allows every address.
pub fn check_ip(limits: &KeyLimits, client_ip: Option<&str>) -> Result<(), GuardViolation> {
    if limits.ip_allowlist.is_empty() {
        return Ok(());
    }
    match client_ip {
        Some(ip) if limits.ip_allowlist.iter().any(|allowed| allowed.trim() == ip.trim()) => Ok(()),
        _ => Err(violation("ip_allowlist", "this API key may not be used from this address".to_owned())),
    }
}

fn violation(limit: &'static str, message: String) -> GuardViolation {
    GuardViolation { limit, message }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(ticker: &'static str, count: i64, notional: i64, used: i64) -> OrderContext<'static> {
        OrderContext { ticker, event_ticker: "XEV-1", count, notional_micro_usdc: notional, daily_notional_used_micro_usdc: used }
    }

    #[test]
    fn unrestricted_key_allows_everything() {
        let l = KeyLimits::default();
        assert!(l.is_unrestricted());
        assert!(check_order(&l, &order("SX-A", 1_000_000, i64::MAX / 2, 0)).is_ok());
        assert!(check_mutation(&l).is_ok());
        assert!(check_ip(&l, None).is_ok());
    }

    #[test]
    fn each_limit_is_reported_by_name() {
        let l = KeyLimits {
            max_order_notional_micro_usdc: Some(5_000_000),
            max_order_count: Some(10),
            max_daily_notional_micro_usdc: Some(20_000_000),
            allowed_tickers: vec!["SX-A".into()],
            allowed_event_tickers: vec!["XEV-1".into()],
            ..Default::default()
        };
        assert!(check_order(&l, &order("SX-A", 10, 5_000_000, 0)).is_ok());
        assert_eq!(check_order(&l, &order("SX-B", 1, 1, 0)).unwrap_err().limit, "allowed_tickers");
        assert_eq!(check_order(&l, &order("sx-a", 11, 1, 0)).unwrap_err().limit, "max_order_count", "ticker match is case-insensitive");
        assert_eq!(check_order(&l, &order("SX-A", 1, 5_000_001, 0)).unwrap_err().limit, "max_order_notional_micro_usdc");
        assert_eq!(check_order(&l, &order("SX-A", 1, 5_000_000, 15_000_001)).unwrap_err().limit, "max_daily_notional_micro_usdc");
        let other_event = OrderContext { event_ticker: "XEV-2", ..order("SX-A", 1, 1, 0) };
        assert_eq!(check_order(&l, &other_event).unwrap_err().limit, "allowed_event_tickers");
    }

    #[test]
    fn read_only_blocks_orders_and_mutations() {
        let l = KeyLimits { read_only: true, ..Default::default() };
        assert_eq!(check_order(&l, &order("SX-A", 1, 1, 0)).unwrap_err().limit, "read_only");
        assert_eq!(check_mutation(&l).unwrap_err().limit, "read_only");
    }

    #[test]
    fn ip_allowlist() {
        let l = KeyLimits { ip_allowlist: vec!["203.0.113.7".into()], ..Default::default() };
        assert!(check_ip(&l, Some("203.0.113.7")).is_ok());
        assert_eq!(check_ip(&l, Some("203.0.113.8")).unwrap_err().limit, "ip_allowlist");
        assert_eq!(check_ip(&l, None).unwrap_err().limit, "ip_allowlist");
    }

    #[test]
    fn json_roundtrip_and_fail_closed() {
        assert!(KeyLimits::from_json("").unwrap().is_unrestricted());
        assert!(KeyLimits::from_json("null").unwrap().is_unrestricted());
        let l = KeyLimits::from_json(r#"{"max_order_count":5,"allowed_tickers":["SX-A"]}"#).unwrap();
        assert_eq!(l.max_order_count, Some(5));
        assert_eq!(KeyLimits::from_json(&l.to_json()).unwrap(), l);
        assert!(KeyLimits::from_json(r#"{"max_order_count":0}"#).is_err(), "non-positive caps rejected");
        assert!(KeyLimits::from_json(r#"{"max_order_cuont":5}"#).is_err(), "unknown fields rejected, not ignored");
        assert!(KeyLimits::from_json("{not json").is_err());
    }

    #[test]
    fn child_keys_cannot_widen_limits() {
        let parent = KeyLimits { max_order_count: Some(10), allowed_tickers: vec!["SX-A".into(), "SX-B".into()], ..Default::default() };
        let tighter = KeyLimits { max_order_count: Some(5), allowed_tickers: vec!["SX-A".into()], ..Default::default() };
        let wider_count = KeyLimits { max_order_count: Some(11), allowed_tickers: vec!["SX-A".into()], ..Default::default() };
        let no_cap = KeyLimits { allowed_tickers: vec!["SX-A".into()], ..Default::default() };
        let other_ticker = KeyLimits { max_order_count: Some(5), allowed_tickers: vec!["SX-C".into()], ..Default::default() };
        let all_tickers = KeyLimits { max_order_count: Some(5), ..Default::default() };
        assert!(tighter.is_within(&parent));
        assert!(!wider_count.is_within(&parent));
        assert!(!no_cap.is_within(&parent));
        assert!(!other_ticker.is_within(&parent));
        assert!(!all_tickers.is_within(&parent));
        assert!(parent.is_within(&KeyLimits::default()), "anything is within an unrestricted parent");
        let ro_parent = KeyLimits { read_only: true, ..Default::default() };
        assert!(!KeyLimits::default().is_within(&ro_parent));
    }
}
