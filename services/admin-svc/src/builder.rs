//! The one place contracts get validated and listed (plan steps 22-24). Manual create, workbook
//! import, templates and market requests all go through `build`, so the rules live here only.
//!
//! `build` never overwrites: an existing ticker is skipped, an existing event is reused only when
//! its series matches. A batch is all-or-nothing: any error rejects every contract in it.

use crate::{audit, auth::Operator, error::ApiError, AppState};
use axum::{extract::State, Json};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};

/// Series the seed scripts rewrite on every start; the panel must never list into them.
const RESERVED_SERIES: &[&str] = &["XLSX-STANDARD", "XLSX-REGIONAL"];
/// The sections the public site files markets under; anything else lands in "Other".
pub const CATEGORIES: &[&str] = &[
    "Economics",
    "Finance",
    "Crypto",
    "Commodities",
    "Climate",
    "Geopolitics / Shipping",
    "Elections",
    "Energy",
];
const MAX_BATCH: usize = 200;

// ---------------------------------------------------------------- request types

#[derive(Debug, Clone, Deserialize)]
pub struct SeriesDraft {
    pub series_ticker: String,
    pub title: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EventDraft {
    pub event_ticker: String,
    pub series_ticker: String,
    pub title: String,
    pub description: Option<String>,
    pub expected_resolution_at: DateTime<Utc>,
    /// Strike grid for range payoffs, e.g. 100 for two decimals.
    pub outcome_divider: Option<i64>,
    pub outcome_step: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Kind {
    Binary,
    Scalar,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Binary => "BINARY",
            Kind::Scalar => "SCALAR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum InitialState {
    Draft,
    Listed,
    #[default]
    Open,
}

impl InitialState {
    fn as_str(self) -> &'static str {
        match self {
            InitialState::Draft => "DRAFT",
            InitialState::Listed => "LISTED",
            InitialState::Open => "OPEN",
        }
    }
}

/// A decimal written as text ("4.25") or a JSON number; never held as a float.
#[derive(Debug, Clone)]
pub struct DecText(pub String);

impl<'de> Deserialize<'de> for DecText {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Any {
            S(String),
            I(i64),
            F(f64),
        }
        Ok(DecText(match Any::deserialize(d)? {
            Any::S(s) => s,
            Any::I(i) => i.to_string(),
            Any::F(f) => format!("{f}"),
        }))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PayoffDraft {
    Above {
        strike: DecText,
        #[serde(default)]
        inclusive: bool,
    },
    Below {
        strike: DecText,
        #[serde(default)]
        inclusive: bool,
    },
    Between {
        lo: DecText,
        hi: DecText,
    },
    Categories {
        yes_values: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Encoding {
    pub divider: Option<i64>,
    pub decimals: Option<i64>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub compact_thousands: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContractMeta {
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub subcategory: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub pair_id: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub short_title: String,
    #[serde(default)]
    pub why_now: String,
    /// The question with `{strike}` where the strike goes; lets "copy from last event" reuse it.
    #[serde(default)]
    pub question_template: String,
    pub encoding: Option<Encoding>,
    /// Extra columns (a workbook row, say); stored under `settlement_rule.workbook`.
    #[serde(default)]
    pub extra: Value,
}

fn default_max_order() -> i64 {
    100_000
}
fn default_position_limit() -> i64 {
    250_000
}
fn default_payout() -> i64 {
    100
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContractDraft {
    pub ticker: String,
    pub event_ticker: String,
    pub series_ticker: String,
    pub kind: Kind,
    pub question: Option<String>,
    pub underlying: Option<String>,
    pub tick_size: i64,
    pub min_price_ticks: i64,
    pub max_price_ticks: i64,
    pub divider: Option<i64>,
    pub multiplier_micro_per_display_unit: Option<i64>,
    #[serde(default = "default_max_order")]
    pub max_order_size: i64,
    #[serde(default = "default_position_limit")]
    pub position_limit_per_user: i64,
    #[serde(default)]
    pub state: InitialState,
    pub open_at: Option<DateTime<Utc>>,
    pub close_at: DateTime<Utc>,
    pub expected_resolution_at: DateTime<Utc>,
    #[serde(default)]
    pub settlement_source: String,
    pub payoff: Option<PayoffDraft>,
    #[serde(default = "default_payout")]
    pub payout_ticks: i64,
    #[serde(default)]
    pub meta: ContractMeta,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BuildRequest {
    pub series: Option<SeriesDraft>,
    pub event: Option<EventDraft>,
    pub contracts: Vec<ContractDraft>,
    /// Required to commit a batch that still has warnings.
    #[serde(default)]
    pub accept_warnings: bool,
    /// Post a New listings item for each event in the batch (ticked by default in the form).
    #[serde(default = "announce_by_default")]
    pub announce: bool,
}

fn announce_by_default() -> bool {
    true
}

// ---------------------------------------------------------------- findings

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finding {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: String,
}

fn err(code: &'static str, message: impl Into<String>) -> Finding {
    Finding {
        code,
        severity: "error",
        message: message.into(),
    }
}
fn warn(code: &'static str, message: impl Into<String>) -> Finding {
    Finding {
        code,
        severity: "warning",
        message: message.into(),
    }
}

// ---------------------------------------------------------------- decimals

/// An exact decimal: `mant / 10^scale`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dec {
    mant: i128,
    scale: u32,
}

pub fn parse_dec(text: &str) -> Option<Dec> {
    let t = text.trim();
    let (neg, rest) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let (int, frac) = rest.split_once('.').unwrap_or((rest, ""));
    if (int.is_empty() && frac.is_empty())
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || int.len() > 18
        || frac.len() > 12
    {
        return None;
    }
    let digits = format!("{int}{frac}");
    let mant: i128 = digits.parse().ok()?;
    Some(Dec {
        mant: if neg { -mant } else { mant },
        scale: frac.len() as u32,
    })
}

impl Dec {
    /// `self * factor` when that is a whole number, else `None` (never rounds).
    pub fn times(self, factor: i64) -> Option<i128> {
        let p = 10i128.checked_pow(self.scale)?;
        let m = self.mant.checked_mul(factor as i128)?;
        if m % p == 0 {
            Some(m / p)
        } else {
            None
        }
    }
}

/// The `payoff_rule` JSON for a draft, at outcome divider `d`.
pub fn payoff_rule(payoff: &PayoffDraft, d: i64) -> Result<Value, String> {
    let scaled = |v: &DecText, what: &str| -> Result<i128, String> {
        let dec = parse_dec(&v.0).ok_or_else(|| format!("{what} \"{}\" is not a number", v.0))?;
        dec.times(d).ok_or_else(|| {
            format!(
                "{what} {} has more decimals than the outcome divider {d} allows",
                v.0
            )
        })
    };
    let n = |x: i128| -> Result<Value, String> {
        i64::try_from(x)
            .map(|v| json!(v))
            .map_err(|_| "strike is too large".to_string())
    };
    match payoff {
        PayoffDraft::Above { strike, inclusive } => {
            let s = scaled(strike, "strike")?;
            Ok(
                json!({"type":"range","lo": n(if *inclusive { s } else { s + 1 })?,"hi":null,"outcome_divider":d}),
            )
        }
        PayoffDraft::Below { strike, inclusive } => {
            let s = scaled(strike, "strike")?;
            Ok(
                json!({"type":"range","lo":null,"hi": n(if *inclusive { s } else { s - 1 })?,"outcome_divider":d}),
            )
        }
        PayoffDraft::Between { lo, hi } => {
            let (a, b) = (scaled(lo, "lower bound")?, scaled(hi, "upper bound")?);
            if a > b {
                return Err("the lower bound is above the upper bound".into());
            }
            Ok(json!({"type":"range","lo": n(a)?,"hi": n(b)?,"outcome_divider":d}))
        }
        PayoffDraft::Categories { yes_values } => {
            let vals: Vec<&str> = yes_values
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if vals.is_empty() {
                return Err("list at least one winning category".into());
            }
            Ok(json!({"type":"categories","yes_values": vals}))
        }
    }
}

/// A monthly `YYMON` code inside a ticker (not followed by a day), e.g. `USCPIYOY-26DEC` -> (2026, 12).
pub fn ticker_month(t: &str) -> Option<(i32, u32)> {
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let b = t.as_bytes();
    if b.len() < 5 {
        return None;
    }
    for i in 0..=b.len() - 5 {
        if i > 0 && b[i - 1].is_ascii_digit() {
            continue;
        }
        if !(b[i].is_ascii_digit() && b[i + 1].is_ascii_digit()) {
            continue;
        }
        let Some(m) = MONTHS.iter().position(|m| m.as_bytes() == &b[i + 2..i + 5]) else {
            continue;
        };
        // A day code (`26DEC15`) is the daily format, handled by `ticker_date`.
        if b.len() >= i + 7 && b[i + 5].is_ascii_digit() && b[i + 6].is_ascii_digit() {
            continue;
        }
        let year: i32 = t[i..i + 2].parse().ok()?;
        return Some((2000 + year, m as u32 + 1));
    }
    None
}

/// The close falls in the ticker's month (or on the first morning of the next one, like the daily rule).
pub fn month_matches(year: i32, month: u32, close_at: DateTime<Utc>) -> bool {
    let day = close_at.date_naive();
    let same = |d: NaiveDate| d.year() == year && d.month() == month;
    same(day) || day.pred_opt().is_some_and(same)
}

/// The strike a binary ticker carries: `SX-USCPIYOY-26DEC-T1.5` -> "1.5".
pub fn ticker_strike(t: &str) -> Option<String> {
    let rest = t.strip_prefix("SX-")?;
    let at = rest.rfind("-T")?;
    let k = &rest[at + 2..];
    (!k.is_empty() && parse_dec(k).is_some()).then(|| k.to_string())
}

/// Reads a stored range `payoff_rule` back into ("above" | "below" | "between", inclusive).
pub fn payoff_direction(rule: &Value, strike: Option<&str>) -> Option<(&'static str, Option<bool>)> {
    if rule.get("type").and_then(Value::as_str) != Some("range") {
        return None;
    }
    let div = rule.get("outcome_divider").and_then(Value::as_i64)?;
    let (lo, hi) = (rule.get("lo").and_then(Value::as_i64), rule.get("hi").and_then(Value::as_i64));
    let scaled = strike.and_then(|k| parse_dec(k)?.times(div)).and_then(|v| i64::try_from(v).ok());
    match (lo, hi) {
        (Some(lo), None) => Some(("above", scaled.map(|s| lo == s))),
        (None, Some(hi)) => Some(("below", scaled.map(|s| hi == s))),
        (Some(_), Some(_)) => Some(("between", None)),
        _ => None,
    }
}

// ---------------------------------------------------------------- pure checks

/// Template markers that must never reach a live contract: `<K>`, `{x}`, `<candidate>`.
pub fn has_unresolved_text(s: &str) -> bool {
    if s.contains('{') || s.contains('}') {
        return true;
    }
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '<' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == '_') {
                j += 1;
            }
            if j > i + 1 && j < b.len() && b[j] == '>' {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub fn ticker_ok(t: &str) -> bool {
    let n = t.len();
    (3..=64).contains(&n)
        && t.bytes().next().is_some_and(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && t.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// A `YYMONDD` code inside a ticker, e.g. `26OCT15` -> 2026-10-15.
pub fn ticker_date(t: &str) -> Option<NaiveDate> {
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let b = t.as_bytes();
    if b.len() < 7 {
        return None;
    }
    for i in 0..=b.len() - 7 {
        let w = &t[i..i + 7];
        let digits = |s: &str| s.bytes().all(|c| c.is_ascii_digit());
        if !(digits(&w[0..2]) && digits(&w[5..7])) {
            continue;
        }
        if let Some(m) = MONTHS.iter().position(|m| *m == &w[2..5]) {
            let (y, d): (i32, u32) = (w[0..2].parse().ok()?, w[5..7].parse().ok()?);
            if let Some(date) = NaiveDate::from_ymd_opt(2000 + y, m as u32 + 1, d) {
                return Some(date);
            }
        }
    }
    None
}

fn blank(s: &Option<String>) -> bool {
    s.as_deref().map(str::trim).unwrap_or("").is_empty()
}

/// Facts the pure checks need that come from outside the draft.
#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub now: DateTime<Utc>,
    /// The event's strike grid (existing event or the draft one).
    pub event_divider: Option<i64>,
}

/// What a contract will be stored as, once its checks pass.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub divider: i64,
    pub tick_value_micro: i64,
    pub payoff_rule: Option<Value>,
}

pub fn check_contract(d: &ContractDraft, ctx: &Ctx) -> (Vec<Finding>, Option<Resolved>) {
    let mut f: Vec<Finding> = Vec::new();

    // identity
    if !ticker_ok(&d.ticker) {
        f.push(err(
            "TICKER_FORMAT",
            "The ticker must be 3-64 characters: capital letters, digits, '.' and '-', starting with a letter or digit.",
        ));
    }
    match d.kind {
        Kind::Binary if !d.ticker.starts_with("SX-") => f.push(warn(
            "TICKER_PREFIX",
            "Binary tickers normally start with SX-.",
        )),
        Kind::Scalar if !d.ticker.starts_with("SXF-") => f.push(warn(
            "TICKER_PREFIX",
            "Futures tickers normally start with SXF-.",
        )),
        _ => {}
    }
    if RESERVED_SERIES.contains(&d.series_ticker.as_str()) {
        f.push(err(
            "RESERVED_SERIES",
            format!(
                "{} belongs to the seed catalog and is rewritten on every deploy; use another series.",
                d.series_ticker
            ),
        ));
    }

    // free text
    let texts: [(&str, &str); 6] = [
        ("ticker", d.ticker.as_str()),
        ("question", d.question.as_deref().unwrap_or("")),
        ("underlying", d.underlying.as_deref().unwrap_or("")),
        ("settlement source", d.settlement_source.as_str()),
        ("short title", d.meta.short_title.as_str()),
        ("why now", d.meta.why_now.as_str()),
    ];
    for (name, text) in texts {
        if has_unresolved_text(text) {
            f.push(err(
                "UNRESOLVED_TEMPLATE_TEXT",
                format!("The {name} still contains template text (<...> or {{...}})."),
            ));
        }
        if text.chars().count() > 2000 {
            f.push(err("TEXT_TOO_LONG", format!("The {name} is too long.")));
        }
    }
    if d.settlement_source.trim().is_empty() {
        f.push(err(
            "MISSING_SOURCE",
            "Name the settlement source (who publishes the number that decides this).",
        ));
    }

    // price grid
    let mut ok_grid = true;
    if d.tick_size <= 0 {
        f.push(err("TICK_SIZE", "The tick size must be above zero."));
        ok_grid = false;
    }
    if d.min_price_ticks <= 0 || d.min_price_ticks >= d.max_price_ticks {
        f.push(err(
            "PRICE_BAND",
            "The price band needs 0 < minimum < maximum.",
        ));
        ok_grid = false;
    }
    if ok_grid && (d.min_price_ticks % d.tick_size != 0 || d.max_price_ticks % d.tick_size != 0) {
        f.push(err(
            "PRICE_BAND",
            "The band ends must be whole multiples of the tick size.",
        ));
    }
    if d.max_order_size <= 0 || d.position_limit_per_user <= 0 {
        f.push(err("LIMITS", "The order size and position limit must be above zero."));
    } else if d.max_order_size > 1_000_000_000 || d.position_limit_per_user > 1_000_000_000 {
        f.push(err("LIMITS", "The order size or position limit is unreasonably large."));
    }

    // kind-specific shape
    let mut divider = d.divider.unwrap_or(match d.kind {
        Kind::Binary => 100,
        Kind::Scalar => 0,
    });
    let mut tick_value = 0i64;
    match d.kind {
        Kind::Binary => {
            let q_empty = blank(&d.question);
            if q_empty {
                f.push(err("MISSING_QUESTION", "A binary contract needs a question."));
            }
            if d.tick_size != 1
                || d.min_price_ticks != 1
                || d.max_price_ticks != 99
                || d.payout_ticks != 100
                || divider != 100
            {
                f.push(err(
                    "BINARY_SHAPE",
                    "Binary contracts trade 1-99 in steps of 1 and pay 100 (divider 100).",
                ));
                divider = 100;
            }
            if d.multiplier_micro_per_display_unit.is_some() {
                f.push(err(
                    "BINARY_SHAPE",
                    "A binary contract has no multiplier.",
                ));
            }
        }
        Kind::Scalar => {
            if blank(&d.underlying) {
                f.push(err(
                    "MISSING_UNDERLYING",
                    "A futures contract needs an underlying (what is measured).",
                ));
            }
            if d.payoff.is_some() {
                f.push(err(
                    "PAYOFF_ON_SCALAR",
                    "Only binary contracts have a payoff rule.",
                ));
            }
            match (divider, d.multiplier_micro_per_display_unit) {
                (dv, Some(m)) if dv > 0 && m > 0 => {
                    if m % dv != 0 {
                        f.push(err(
                            "SCALAR_SCALING_INVALID",
                            format!("The multiplier {m} does not divide evenly by the divider {dv}; the value of one tick would have to be rounded."),
                        ));
                    } else {
                        tick_value = m / dv;
                    }
                }
                _ => f.push(err(
                    "SCALAR_SCALING_INVALID",
                    "A futures contract needs a divider above zero and a multiplier above zero.",
                )),
            }
        }
    }

    // times
    let t = ctx.now;
    if d.state != InitialState::Draft && d.close_at <= t {
        f.push(err(
            "CLOSE_IN_PAST",
            "The close time is in the past; only a draft may have one.",
        ));
    }
    if d.expected_resolution_at < d.close_at {
        f.push(err(
            "RESOLUTION_BEFORE_CLOSE",
            "The expected resolution is before the close time.",
        ));
    }
    if d.open_at.is_some_and(|o| o > d.close_at) {
        f.push(err("OPEN_AFTER_CLOSE", "The open time is after the close time."));
    }
    if let Some(code) = ticker_date(&d.ticker) {
        let day = d.close_at.date_naive();
        if code != day && code.succ_opt() != Some(day) {
            f.push(warn(
                "TICKER_DATE_MISMATCH",
                format!(
                    "The ticker says {code} but the contract closes on {} (UTC).",
                    day
                ),
            ));
        }
    }
    if ticker_date(&d.ticker).is_none() {
        if let Some((year, month)) = ticker_month(&d.ticker) {
            if !month_matches(year, month, d.close_at) {
                f.push(warn(
                    "TICKER_MONTH_MISMATCH",
                    format!(
                        "The ticker says {year}-{month:02} but the contract closes on {} (UTC).",
                        d.close_at.date_naive()
                    ),
                ));
            }
        }
    }
    if !d.meta.category.is_empty() && !CATEGORIES.contains(&d.meta.category.as_str()) {
        f.push(warn(
            "UNKNOWN_CATEGORY",
            format!(
                "\"{}\" is not one of the site sections, so it will be filed under Other.",
                d.meta.category
            ),
        ));
    }
    if d.meta.category.is_empty() {
        f.push(warn(
            "UNKNOWN_CATEGORY",
            "No category set, so it will be filed under Other.",
        ));
    }

    // payoff
    let mut rule = None;
    if d.kind == Kind::Binary {
        if let Some(p) = &d.payoff {
            match ctx.event_divider {
                None => f.push(err(
                    "EVENT_GRID_MISSING",
                    "A payoff rule needs an event with an outcome divider (for example 100 for two decimals).",
                )),
                Some(dv) => match payoff_rule(p, dv) {
                    Ok(v) => rule = Some(v),
                    Err(m) => f.push(err("STRIKE_PRECISION", m)),
                },
            }
            // Wording against the inclusive flag.
            if let (Some(q), PayoffDraft::Above { inclusive, .. } | PayoffDraft::Below { inclusive, .. }) =
                (d.question.as_deref(), p)
            {
                let q = q.to_lowercase();
                let directional = ["above", "below", "over", "under", "exceed", "more than", "less than"]
                    .iter()
                    .any(|w| q.contains(w));
                let says_inclusive = ["or equal", "at or ", "at least", "at most", ">=", "<=", "≥", "≤"]
                    .iter()
                    .any(|w| q.contains(w));
                if directional && *inclusive != says_inclusive {
                    f.push(warn(
                        "STRICTNESS_UNSTATED",
                        if *inclusive {
                            "The payoff includes the strike itself but the question does not say \"or equal\"."
                        } else {
                            "The question says \"or equal\" but the payoff excludes the strike itself."
                        },
                    ));
                }
            }
        }
    }

    let resolved = if f.iter().any(|x| x.severity == "error") {
        None
    } else {
        Some(Resolved {
            divider,
            tick_value_micro: tick_value,
            payoff_rule: rule,
        })
    };
    (f, resolved)
}

/// Checks that need the whole batch: shared pair ids and strike bands.
pub fn check_batch(drafts: &[ContractDraft]) -> HashMap<String, Vec<Finding>> {
    let mut out: HashMap<String, Vec<Finding>> = HashMap::new();
    let mut by_pair: HashMap<&str, Vec<&ContractDraft>> = HashMap::new();
    for d in drafts {
        if !d.meta.pair_id.is_empty() {
            by_pair.entry(d.meta.pair_id.as_str()).or_default().push(d);
        }
    }
    for (pair, group) in by_pair {
        let Some(future) = group.iter().find(|d| d.kind == Kind::Scalar) else {
            continue;
        };
        for d in &group {
            if d.ticker == future.ticker {
                continue;
            }
            if d.close_at != future.close_at {
                out.entry(d.ticker.clone()).or_default().push(warn(
                    "PAIR_NOT_COEXPIRING",
                    format!("{} closes at a different time than its future {} (pair {pair}).", d.ticker, future.ticker),
                ));
            }
            if d.settlement_source.trim() != future.settlement_source.trim() {
                out.entry(d.ticker.clone()).or_default().push(warn(
                    "PAIR_SOURCE_TEXT_DIFFERS",
                    format!("The settlement source differs from the future {}.", future.ticker),
                ));
            }
            // Strikes must sit inside the future's price band (display units).
            let strikes: Vec<&DecText> = match &d.payoff {
                Some(PayoffDraft::Above { strike, .. }) | Some(PayoffDraft::Below { strike, .. }) => vec![strike],
                Some(PayoffDraft::Between { lo, hi }) => vec![lo, hi],
                _ => vec![],
            };
            let fd = future.divider.unwrap_or(0);
            if fd > 0 {
                for s in strikes {
                    if let Some(ticks) = parse_dec(&s.0).and_then(|v| v.times(fd)) {
                        if ticks < future.min_price_ticks as i128 || ticks > future.max_price_ticks as i128 {
                            out.entry(d.ticker.clone()).or_default().push(warn(
                                "BAND_DOES_NOT_CONTAIN_STRIKES",
                                format!("Strike {} is outside the price band of the future {}.", s.0, future.ticker),
                            ));
                        }
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- the build

#[derive(Debug, Serialize)]
pub struct ContractReport {
    pub ticker: String,
    /// `create`, `skip` (already exists) or `invalid`.
    pub outcome: &'static str,
    pub findings: Vec<Finding>,
    pub tick_value_micro: Option<i64>,
    pub payoff_rule: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct BuildResult {
    pub dry_run: bool,
    pub created: Vec<String>,
    pub skipped: Vec<Value>,
    pub errors: Vec<Value>,
    pub warnings: usize,
    pub reports: Vec<ContractReport>,
    /// Batch-level problems that are not about one contract.
    pub batch_findings: Vec<Finding>,
}

/// Where a batch came from; recorded in the audit log and on the contract.
pub enum Source {
    Manual,
}

impl Source {
    fn label(&self) -> &'static str {
        match self {
            Source::Manual => "MANUAL",
        }
    }
}

pub async fn build(
    pool: &sqlx::PgPool,
    operator: &crate::auth::OperatorRow,
    source: Source,
    req: &BuildRequest,
    dry_run: bool,
) -> Result<BuildResult, ApiError> {
    if req.contracts.is_empty() {
        return Err(ApiError::invalid("Add at least one contract."));
    }
    if req.contracts.len() > MAX_BATCH {
        return Err(ApiError::invalid(format!(
            "At most {MAX_BATCH} contracts per batch."
        )));
    }
    let now = Utc::now();
    let mut batch_findings: Vec<Finding> = Vec::new();

    // What already exists.
    let tickers: Vec<String> = req.contracts.iter().map(|c| c.ticker.clone()).collect();
    let existing: HashSet<String> =
        sqlx::query("SELECT ticker FROM refdata.contracts WHERE ticker = ANY($1)")
            .bind(&tickers)
            .fetch_all(pool)
            .await?
            .iter()
            .map(|r| r.get::<String, _>("ticker"))
            .collect();
    let mut event_tickers: Vec<String> = req.contracts.iter().map(|c| c.event_ticker.clone()).collect();
    if let Some(e) = &req.event {
        event_tickers.push(e.event_ticker.clone());
    }
    let event_rows = sqlx::query(
        "SELECT event_ticker, series_ticker, outcome_divider FROM refdata.events WHERE event_ticker = ANY($1)",
    )
    .bind(&event_tickers)
    .fetch_all(pool)
    .await?;
    let existing_events: HashMap<String, (String, Option<i64>)> = event_rows
        .iter()
        .map(|r| {
            (
                r.get::<String, _>("event_ticker"),
                (r.get::<String, _>("series_ticker"), r.get::<Option<i64>, _>("outcome_divider")),
            )
        })
        .collect();
    let mut series_tickers: Vec<String> = req.contracts.iter().map(|c| c.series_ticker.clone()).collect();
    if let Some(s) = &req.series {
        series_tickers.push(s.series_ticker.clone());
    }
    if let Some(e) = &req.event {
        series_tickers.push(e.series_ticker.clone());
    }
    let existing_series: HashSet<String> =
        sqlx::query("SELECT series_ticker FROM refdata.series WHERE series_ticker = ANY($1)")
            .bind(&series_tickers)
            .fetch_all(pool)
            .await?
            .iter()
            .map(|r| r.get::<String, _>("series_ticker"))
            .collect();

    // Drafts supplied with the request.
    let draft_event = req.event.as_ref();
    let draft_series = req.series.as_ref();
    if let Some(s) = draft_series {
        if !ticker_ok(&s.series_ticker) || s.title.trim().is_empty() {
            batch_findings.push(err("SERIES_INVALID", "The series needs a ticker (capitals, digits, . -) and a title."));
        }
        if RESERVED_SERIES.contains(&s.series_ticker.as_str()) {
            batch_findings.push(err("RESERVED_SERIES", "That series belongs to the seed catalog."));
        }
    }
    if let Some(e) = draft_event {
        if !ticker_ok(&e.event_ticker) || e.title.trim().is_empty() {
            batch_findings.push(err("EVENT_INVALID", "The event needs a ticker (capitals, digits, . -) and a title."));
        }
        if e.outcome_divider.is_some_and(|d| d <= 0) || e.outcome_step.is_some_and(|s| s <= 0) {
            batch_findings.push(err("EVENT_INVALID", "The outcome divider and step must be above zero."));
        }
        for (name, text) in [("event title", e.title.as_str()), ("event description", e.description.as_deref().unwrap_or(""))] {
            if has_unresolved_text(text) {
                batch_findings.push(err("UNRESOLVED_TEMPLATE_TEXT", format!("The {name} still contains template text.")));
            }
        }
    }

    // Duplicate tickers inside the batch.
    let mut seen = HashSet::new();
    for t in &tickers {
        if !seen.insert(t.as_str()) {
            batch_findings.push(err("DUPLICATE_IN_BATCH", format!("{t} appears twice in this batch.")));
        }
    }

    let batch_notes = check_batch(&req.contracts);
    let mut reports = Vec::new();
    let mut to_create: Vec<(&ContractDraft, Resolved)> = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    let mut warnings = 0usize;

    for d in &req.contracts {
        if existing.contains(&d.ticker) {
            skipped.push(json!({"ticker": d.ticker, "reason": "already exists"}));
            reports.push(ContractReport {
                ticker: d.ticker.clone(),
                outcome: "skip",
                findings: vec![],
                tick_value_micro: None,
                payoff_rule: None,
            });
            continue;
        }
        // The event this contract hangs off: a draft in the request, an existing one, or missing.
        let (event_series, event_divider) = match (draft_event.filter(|e| e.event_ticker == d.event_ticker), existing_events.get(&d.event_ticker)) {
            (_, Some((s, dv))) => (Some(s.clone()), *dv),
            (Some(e), None) => (Some(e.series_ticker.clone()), e.outcome_divider),
            (None, None) => (None, None),
        };
        let (mut findings, resolved) = check_contract(d, &Ctx { now, event_divider });
        match &event_series {
            None => findings.push(err("EVENT_MISSING", format!("Event {} does not exist; add it in this request.", d.event_ticker))),
            Some(s) if *s != d.series_ticker => findings.push(err(
                "EVENT_SERIES_MISMATCH",
                format!("Event {} belongs to series {s}, not {}.", d.event_ticker, d.series_ticker),
            )),
            _ => {}
        }
        if !existing_series.contains(&d.series_ticker) && draft_series.map(|s| s.series_ticker.as_str()) != Some(d.series_ticker.as_str()) {
            findings.push(err("SERIES_MISSING", format!("Series {} does not exist; add it in this request.", d.series_ticker)));
        }
        if let Some(extra) = batch_notes.get(&d.ticker) {
            findings.extend(extra.iter().cloned());
        }
        if d.kind == Kind::Binary && d.state == InitialState::Open {
            if let Some(q) = d.question.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                let dup: Option<i64> = sqlx::query_scalar(
                    "SELECT count(*) FROM refdata.contracts WHERE state = 'OPEN' AND lower(btrim(question)) = lower($1)",
                )
                .bind(q)
                .fetch_one(pool)
                .await?;
                if dup.unwrap_or(0) > 0 {
                    findings.push(warn("DUPLICATE_QUESTION", "Another open contract has exactly this question."));
                }
            }
        }
        let has_error = findings.iter().any(|f| f.severity == "error");
        warnings += findings.iter().filter(|f| f.severity == "warning").count();
        if has_error {
            for f in findings.iter().filter(|f| f.severity == "error") {
                errors.push(json!({"ticker": d.ticker, "code": f.code, "message": f.message}));
            }
        }
        let (tv, pr) = resolved
            .as_ref()
            .map(|r| (Some(r.tick_value_micro), r.payoff_rule.clone()))
            .unwrap_or((None, None));
        reports.push(ContractReport {
            ticker: d.ticker.clone(),
            outcome: if has_error { "invalid" } else { "create" },
            findings,
            tick_value_micro: tv,
            payoff_rule: pr,
        });
        if !has_error {
            if let Some(r) = resolved {
                to_create.push((d, r));
            }
        }
    }
    for f in &batch_findings {
        if f.severity == "error" {
            errors.push(json!({"ticker": null, "code": f.code, "message": f.message}));
        }
    }

    let mut result = BuildResult {
        dry_run,
        created: vec![],
        skipped,
        errors,
        warnings,
        reports,
        batch_findings,
    };
    if !result.errors.is_empty() {
        return Ok(result);
    }

    // Insert for real (or insert and roll back, to catch anything the database itself refuses).
    let mut tx = pool.begin().await?;
    let who = format!("admin:{}", operator.username);
    if let Some(s) = draft_series {
        sqlx::query("INSERT INTO refdata.series (series_ticker, title, description) VALUES ($1, $2, $3) ON CONFLICT (series_ticker) DO NOTHING")
            .bind(&s.series_ticker).bind(s.title.trim()).bind(&s.description)
            .execute(&mut *tx).await?;
    }
    if let Some(e) = draft_event {
        sqlx::query(
            "INSERT INTO refdata.events (event_ticker, series_ticker, title, description, expected_resolution_at, outcome_divider, outcome_step) \
             VALUES ($1, $2, $3, $4, $5, $6, COALESCE($7, 1)) ON CONFLICT (event_ticker) DO NOTHING",
        )
        .bind(&e.event_ticker).bind(&e.series_ticker).bind(e.title.trim()).bind(&e.description)
        .bind(e.expected_resolution_at).bind(e.outcome_divider).bind(e.outcome_step)
        .execute(&mut *tx).await?;
    }
    for (d, r) in &to_create {
        let listed = d.state != InitialState::Draft;
        let open_at = match d.state {
            InitialState::Open => Some(d.open_at.unwrap_or(now)),
            _ => d.open_at,
        };
        let m = &d.meta;
        let enc = m.encoding.clone().unwrap_or_default();
        let mut encoding = serde_json::Map::new();
        encoding.insert("divider".into(), json!(enc.divider.unwrap_or(r.divider)));
        if let Some(v) = enc.decimals { encoding.insert("decimals".into(), json!(v)); }
        if let Some(v) = &enc.prefix { encoding.insert("prefix".into(), json!(v)); }
        if let Some(v) = &enc.suffix { encoding.insert("suffix".into(), json!(v)); }
        if let Some(v) = enc.compact_thousands { encoding.insert("compact_thousands".into(), json!(v)); }
        let mut rule = json!({
            "type": if d.kind == Kind::Binary { "binary_event" } else { "scalar_numeric" },
            "category": m.category, "subcategory": m.subcategory, "region": m.region,
            "pair_id": m.pair_id, "priority": m.priority,
            "leg": if d.kind == Kind::Binary { "Binary" } else { "Futures" },
            "short_title": m.short_title, "why_now": m.why_now,
            "encoding": Value::Object(encoding),
            "listing": {"source": source.label(), "operator": operator.username, "listed_at": now.to_rfc3339()},
        });
        if !m.question_template.trim().is_empty() {
            rule["question_template"] = json!(m.question_template.trim());
        }
        if !m.extra.is_null() {
            rule["workbook"] = m.extra.clone();
        }
        sqlx::query(
            "INSERT INTO refdata.contracts (ticker, event_ticker, series_ticker, kind, question, underlying, tick_size, \
               min_price_ticks, max_price_ticks, lower_bound_ticks, upper_bound_ticks, multiplier_micro_usdc, max_order_size, \
               position_limit_per_user, state, listed_at, open_at, close_at, expected_resolution_at, settlement_source, \
               settlement_rule, divider, multiplier_micro_per_display_unit, tick_value_micro, payoff_rule, payout_ticks) \
             VALUES ($1,$2,$3,$4::refdata.contract_kind,$5,$6,$7,$8,$9,$8,$9,$10,$11,$12,$13::refdata.contract_state, \
               CASE WHEN $14 THEN now() END,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24)",
        )
        .bind(&d.ticker).bind(&d.event_ticker).bind(&d.series_ticker).bind(d.kind.as_str())
        .bind(d.question.as_deref().map(str::trim)).bind(d.underlying.as_deref().map(str::trim))
        .bind(d.tick_size).bind(d.min_price_ticks).bind(d.max_price_ticks)
        // Same placeholder the seeded futures carry; settlement reads tick_value_micro instead.
        .bind(if d.kind == Kind::Scalar { Some(1000i64) } else { None })
        .bind(d.max_order_size).bind(d.position_limit_per_user).bind(d.state.as_str())
        .bind(listed).bind(open_at).bind(d.close_at).bind(d.expected_resolution_at)
        .bind(d.settlement_source.trim()).bind(&rule).bind(r.divider)
        .bind(if d.kind == Kind::Scalar { d.multiplier_micro_per_display_unit } else { None })
        .bind(r.tick_value_micro).bind(&r.payoff_rule).bind(d.payout_ticks)
        .execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO refdata.contract_state_history (ticker, old_state, new_state, reason, changed_by) \
             VALUES ($1, NULL, $2::refdata.contract_state, $3, $4)",
        )
        .bind(&d.ticker).bind(d.state.as_str())
        .bind(format!("listed from the admin panel ({})", source.label())).bind(&who)
        .execute(&mut *tx).await?;
        result.created.push(d.ticker.clone());
    }
    if dry_run {
        tx.rollback().await?;
        return Ok(result);
    }
    let announced = if req.announce {
        let listed: Vec<crate::comms::ListedContract> = to_create
            .iter()
            .map(|(d, _)| crate::comms::ListedContract {
                ticker: d.ticker.clone(),
                event_ticker: d.event_ticker.clone(),
                series_ticker: d.series_ticker.clone(),
                future: d.kind == Kind::Scalar,
                tradable: d.state != InitialState::Draft,
                open_at: match d.state {
                    InitialState::Open => None,
                    _ => d.open_at,
                },
                close_at: d.close_at,
            })
            .collect();
        crate::comms::announce_listing(&mut tx, &listed, now).await?
    } else {
        Vec::new()
    };
    sqlx::query("INSERT INTO admin.listing_runs (source, operator_username, created, skipped, errors, detail) VALUES ($1, $2, $3, $4, '[]', $5)")
        .bind(source.label()).bind(&operator.username).bind(&result.created)
        .bind(Value::Array(result.skipped.clone()))
        .bind(json!({"warnings": result.warnings, "accepted_warnings": req.accept_warnings}))
        .execute(&mut *tx).await?;
    audit::record(
        &mut *tx,
        Some((&operator.operator_id, operator.username.as_str())),
        "contract.create",
        "contract",
        &result.created.join(","),
        json!({
            "source": source.label(), "count": result.created.len(), "skipped": result.skipped,
            "warnings": result.reports.iter().flat_map(|r| r.findings.iter().filter(|f| f.severity == "warning").map(|f| json!({"ticker": r.ticker, "code": f.code}))).collect::<Vec<_>>(),
            "event": draft_event.map(|e| e.event_ticker.clone()), "series": draft_series.map(|s| s.series_ticker.clone()),
            "announced": announced,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

// ---------------------------------------------------------------- endpoints

/// Only OWNER and OPERATOR may list contracts; ANALYST is read-only.
pub fn require_writer(operator: &crate::auth::OperatorRow) -> Result<(), ApiError> {
    if operator.role == "OWNER" || operator.role == "OPERATOR" {
        Ok(())
    } else {
        Err(ApiError::forbidden("your role cannot change contracts"))
    }
}

pub async fn validate(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(req): Json<BuildRequest>,
) -> Result<Json<BuildResult>, ApiError> {
    require_writer(&operator)?;
    Ok(Json(build(&state.pool, &operator, Source::Manual, &req, true).await?))
}

pub async fn create(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(req): Json<BuildRequest>,
) -> Result<Json<BuildResult>, ApiError> {
    require_writer(&operator)?;
    // Check first (and let the database veto) so nothing half-lists.
    let preview = build(&state.pool, &operator, Source::Manual, &req, true).await?;
    if !preview.errors.is_empty() {
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            format!("Nothing was listed: {} problem(s) to fix first.", preview.errors.len()),
        ));
    }
    if preview.warnings > 0 && !req.accept_warnings {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "CONFLICT",
            format!("There are {} warning(s); tick \"list anyway\" to go ahead.", preview.warnings),
        ));
    }
    Ok(Json(build(&state.pool, &operator, Source::Manual, &req, false).await?))
}

/// Contracts per event the form shows as already listed.
const OPTIONS_CONTRACTS_PER_EVENT: usize = 300;

/// Series, events and categories the create form offers. Each event lists the contracts already in it.
pub async fn options(
    State(state): State<AppState>,
    _operator: Operator,
) -> Result<Json<Value>, ApiError> {
    let series = sqlx::query("SELECT series_ticker, title FROM refdata.series ORDER BY series_ticker")
        .fetch_all(&state.pool)
        .await?;
    let events = sqlx::query(
        "SELECT event_ticker, series_ticker, title, outcome_divider FROM refdata.events ORDER BY created_at DESC LIMIT 500",
    )
    .fetch_all(&state.pool)
    .await?;
    let tickers: Vec<String> = events.iter().map(|r| r.get::<String, _>("event_ticker")).collect();
    let contract_rows = sqlx::query(
        "SELECT ticker, event_ticker, kind::text AS kind, state::text AS state, payoff_rule, close_at \
         FROM refdata.contracts WHERE event_ticker = ANY($1) ORDER BY event_ticker, ticker",
    )
    .bind(&tickers)
    .fetch_all(&state.pool)
    .await?;
    let mut by_event: HashMap<String, Vec<Value>> = HashMap::new();
    for r in &contract_rows {
        let list = by_event.entry(r.get::<String, _>("event_ticker")).or_default();
        if list.len() >= OPTIONS_CONTRACTS_PER_EVENT {
            continue;
        }
        let ticker: String = r.get("ticker");
        let strike = ticker_strike(&ticker);
        let rule: Option<Value> = r.get("payoff_rule");
        let dir = rule.as_ref().and_then(|v| payoff_direction(v, strike.as_deref()));
        list.push(json!({
            "ticker": ticker, "kind": r.get::<String,_>("kind"), "state": r.get::<String,_>("state"),
            "payoff_rule": rule, "strike": strike,
            "comparator": dir.map(|d| d.0), "inclusive": dir.and_then(|d| d.1),
            "close_at": r.get::<Option<DateTime<Utc>>,_>("close_at"),
        }));
    }
    Ok(Json(json!({
        "categories": CATEGORIES,
        "reserved_series": RESERVED_SERIES,
        "series": series.iter().map(|r| json!({"series_ticker": r.get::<String,_>("series_ticker"), "title": r.get::<String,_>("title")})).collect::<Vec<_>>(),
        "events": events.iter().map(|r| {
            let et = r.get::<String,_>("event_ticker");
            json!({
                "event_ticker": et, "series_ticker": r.get::<String,_>("series_ticker"),
                "title": r.get::<String,_>("title"), "outcome_divider": r.get::<Option<i64>,_>("outcome_divider"),
                "contracts": by_event.get(&et).cloned().unwrap_or_default(),
            })
        }).collect::<Vec<_>>(),
        "year": Utc::now().year(),
    })))
}

/// The newest event in a series with one contract per kind (terms and meta), for "copy from last event".
pub async fn last_event(
    State(state): State<AppState>,
    _operator: Operator,
    axum::extract::Path(series_ticker): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    let series = sqlx::query("SELECT series_ticker, title, description FROM refdata.series WHERE series_ticker = $1")
        .bind(&series_ticker)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("that series does not exist"))?;
    let event = sqlx::query(
        "SELECT event_ticker, title, description, expected_resolution_at, outcome_divider, outcome_step \
         FROM refdata.events WHERE series_ticker = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&series_ticker)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("that series has no events yet"))?;
    let event_ticker: String = event.get("event_ticker");
    let rows = sqlx::query(
        "SELECT ticker, kind::text AS kind, state::text AS state, question, underlying, tick_size, min_price_ticks, \
                max_price_ticks, divider, multiplier_micro_per_display_unit, max_order_size, position_limit_per_user, \
                close_at, open_at, expected_resolution_at, settlement_source, settlement_rule, payoff_rule, payout_ticks \
         FROM refdata.contracts WHERE event_ticker = $1 ORDER BY ticker",
    )
    .bind(&event_ticker)
    .fetch_all(&state.pool)
    .await?;
    let mut strikes: Vec<String> = rows
        .iter()
        .filter(|r| r.get::<String, _>("kind") == "BINARY")
        .filter_map(|r| ticker_strike(&r.get::<String, _>("ticker")))
        .collect();
    strikes.sort_by(|a, b| {
        let key = |s: &String| s.parse::<f64>().unwrap_or(f64::MAX);
        key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    let contract_json = |kind: &str| -> Option<Value> {
        let r = rows.iter().find(|r| r.get::<String, _>("kind") == kind)?;
        let ticker: String = r.get("ticker");
        let rule: Option<Value> = r.get("payoff_rule");
        let strike = ticker_strike(&ticker);
        let dir = rule.as_ref().and_then(|v| payoff_direction(v, strike.as_deref()));
        Some(json!({
            "ticker": ticker, "kind": kind, "state": r.get::<String,_>("state"),
            "question": r.get::<Option<String>,_>("question"),
            "underlying": r.get::<Option<String>,_>("underlying"),
            "tick_size": r.get::<i64,_>("tick_size"),
            "min_price_ticks": r.get::<i64,_>("min_price_ticks"), "max_price_ticks": r.get::<i64,_>("max_price_ticks"),
            "divider": r.get::<Option<i64>,_>("divider"),
            "multiplier_micro_per_display_unit": r.get::<Option<i64>,_>("multiplier_micro_per_display_unit"),
            "max_order_size": r.get::<i64,_>("max_order_size"),
            "position_limit_per_user": r.get::<i64,_>("position_limit_per_user"),
            "close_at": r.get::<Option<DateTime<Utc>>,_>("close_at"),
            "open_at": r.get::<Option<DateTime<Utc>>,_>("open_at"),
            "expected_resolution_at": r.get::<DateTime<Utc>,_>("expected_resolution_at"),
            "settlement_source": r.get::<Option<String>,_>("settlement_source"),
            "payout_ticks": r.get::<i64,_>("payout_ticks"),
            "payoff_rule": rule, "comparator": dir.map(|d| d.0), "inclusive": dir.and_then(|d| d.1),
            "strike": strike,
            // category, subcategory, region, priority, encoding, question_template, ... as stored at listing time
            "meta": r.get::<Value,_>("settlement_rule"),
        }))
    };
    Ok(Json(json!({
        "series": {
            "series_ticker": series.get::<String,_>("series_ticker"), "title": series.get::<String,_>("title"),
            "description": series.get::<Option<String>,_>("description"),
        },
        "event": {
            "event_ticker": event_ticker, "title": event.get::<String,_>("title"),
            "description": event.get::<Option<String>,_>("description"),
            "expected_resolution_at": event.get::<DateTime<Utc>,_>("expected_resolution_at"),
            "outcome_divider": event.get::<Option<i64>,_>("outcome_divider"),
            "outcome_step": event.get::<Option<i64>,_>("outcome_step"),
        },
        "binary": contract_json("BINARY"),
        "scalar": contract_json("SCALAR"),
        "strikes": strikes,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    type Mutator = Box<dyn Fn(&mut ContractDraft)>;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap()
    }
    fn ctx() -> Ctx {
        Ctx { now: now(), event_divider: Some(100) }
    }
    fn dt(d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, d, 23, 59, 0).unwrap()
    }
    fn binary() -> ContractDraft {
        ContractDraft {
            ticker: "SX-TEST-26DEC15-T4.25".into(), event_ticker: "E".into(), series_ticker: "S".into(),
            kind: Kind::Binary, question: Some("Will it be above 4.25?".into()), underlying: None,
            tick_size: 1, min_price_ticks: 1, max_price_ticks: 99, divider: None,
            multiplier_micro_per_display_unit: None, max_order_size: 100_000, position_limit_per_user: 250_000,
            state: InitialState::Open, open_at: None, close_at: dt(15), expected_resolution_at: dt(15),
            settlement_source: "Agency".into(),
            payoff: Some(PayoffDraft::Above { strike: DecText("4.25".into()), inclusive: false }),
            payout_ticks: 100,
            meta: ContractMeta { category: "Economics".into(), ..Default::default() },
        }
    }
    fn future() -> ContractDraft {
        let mut d = binary();
        d.ticker = "SXF-TEST-26DEC15".into();
        d.kind = Kind::Scalar;
        d.question = None;
        d.underlying = Some("The rate".into());
        d.payoff = None;
        d.tick_size = 1; d.min_price_ticks = 1; d.max_price_ticks = 1000;
        d.divider = Some(100);
        d.multiplier_micro_per_display_unit = Some(100_000_000);
        d
    }
    fn binary_with(ticker: &str, close: DateTime<Utc>) -> ContractDraft {
        let mut b = binary();
        b.ticker = ticker.into();
        b.close_at = close;
        b.expected_resolution_at = close;
        b
    }
    fn codes(f: &[Finding]) -> Vec<&'static str> {
        f.iter().map(|x| x.code).collect()
    }
    fn errors(f: &[Finding]) -> Vec<&'static str> {
        f.iter().filter(|x| x.severity == "error").map(|x| x.code).collect()
    }

    #[test]
    fn monthly_ticker_codes_are_read_and_checked() {
        assert_eq!(ticker_month("USCPIYOY-26DEC"), Some((2026, 12)));
        assert_eq!(ticker_month("SX-USCPIYOY-26DEC-T1.5"), Some((2026, 12)));
        // daily codes belong to ticker_date, not here
        assert_eq!(ticker_month("SX-TEST-26DEC15-T4.25"), None);
        assert_eq!(ticker_month("ABC"), None);
        let b = binary_with("SX-USCPIYOY-26DEC-T1.5", dt(15));
        assert!(!codes(&check_contract(&b, &ctx()).0).contains(&"TICKER_MONTH_MISMATCH"));
        let mut early = b.clone();
        early.close_at = Utc.with_ymd_and_hms(2027, 1, 1, 0, 30, 0).unwrap();
        early.expected_resolution_at = early.close_at;
        assert!(!codes(&check_contract(&early, &ctx()).0).contains(&"TICKER_MONTH_MISMATCH"));
        let mut wrong = b.clone();
        wrong.close_at = Utc.with_ymd_and_hms(2027, 1, 20, 12, 0, 0).unwrap();
        wrong.expected_resolution_at = wrong.close_at;
        assert!(codes(&check_contract(&wrong, &ctx()).0).contains(&"TICKER_MONTH_MISMATCH"));
    }

    #[test]
    fn strikes_and_directions_are_read_back() {
        assert_eq!(ticker_strike("SX-USCPIYOY-26DEC-T1.5").as_deref(), Some("1.5"));
        assert_eq!(ticker_strike("SX-A-26DEC-T-0.5").as_deref(), Some("-0.5"));
        assert_eq!(ticker_strike("SX-A-26DEC-Tabc"), None);
        assert_eq!(ticker_strike("SXF-USCPIYOY-26DEC"), None);
        let above = json!({"type":"range","lo":151,"hi":null,"outcome_divider":100});
        assert_eq!(payoff_direction(&above, Some("1.5")), Some(("above", Some(false))));
        let incl = json!({"type":"range","lo":150,"hi":null,"outcome_divider":100});
        assert_eq!(payoff_direction(&incl, Some("1.5")), Some(("above", Some(true))));
        let below = json!({"type":"range","lo":null,"hi":149,"outcome_divider":100});
        assert_eq!(payoff_direction(&below, Some("1.5")), Some(("below", Some(false))));
        assert_eq!(payoff_direction(&json!({"type":"categories"}), None), None);
    }

    #[test]
    fn question_template_is_stored_in_the_rule_only_when_given() {
        let m: ContractMeta = serde_json::from_value(json!({"category":"Economics","question_template":"Above {strike}?"})).unwrap();
        assert_eq!(m.question_template, "Above {strike}?");
        assert!(serde_json::from_value::<ContractMeta>(json!({})).unwrap().question_template.is_empty());
    }

    #[test]
    fn a_good_binary_and_future_pass() {
        let (f, r) = check_contract(&binary(), &ctx());
        assert!(errors(&f).is_empty(), "{f:?}");
        assert!(r.is_some());
        let (f, r) = check_contract(&future(), &ctx());
        assert!(errors(&f).is_empty(), "{f:?}");
        assert_eq!(r.unwrap().tick_value_micro, 1_000_000);
    }

    #[test]
    fn decimals_are_exact() {
        assert_eq!(parse_dec("4.25").unwrap().times(100), Some(425));
        assert_eq!(parse_dec("4.250").unwrap().times(100), Some(425));
        assert_eq!(parse_dec("4.255").unwrap().times(100), None);
        assert_eq!(parse_dec("-0.5").unwrap().times(10), Some(-5));
        assert!(parse_dec("abc").is_none());
        assert!(parse_dec("1e5").is_none());
        assert!(parse_dec("").is_none());
        assert!(parse_dec(".").is_none());
    }

    #[test]
    fn payoff_rules_match_the_seeded_convention() {
        let s = |v: &str| DecText(v.into());
        assert_eq!(payoff_rule(&PayoffDraft::Above { strike: s("4.25"), inclusive: false }, 1000).unwrap(),
            json!({"type":"range","lo":4251,"hi":null,"outcome_divider":1000}));
        assert_eq!(payoff_rule(&PayoffDraft::Above { strike: s("4.00"), inclusive: false }, 100).unwrap(),
            json!({"type":"range","lo":401,"hi":null,"outcome_divider":100}));
        assert_eq!(payoff_rule(&PayoffDraft::Above { strike: s("4"), inclusive: true }, 100).unwrap()["lo"], 400);
        assert_eq!(payoff_rule(&PayoffDraft::Below { strike: s("4"), inclusive: false }, 100).unwrap()["hi"], 399);
        assert_eq!(payoff_rule(&PayoffDraft::Below { strike: s("4"), inclusive: true }, 100).unwrap()["hi"], 400);
        let b = payoff_rule(&PayoffDraft::Between { lo: s("3.5"), hi: s("4") }, 100).unwrap();
        assert_eq!((b["lo"].as_i64(), b["hi"].as_i64()), (Some(350), Some(400)));
        assert!(payoff_rule(&PayoffDraft::Between { lo: s("5"), hi: s("4") }, 100).is_err());
        assert!(payoff_rule(&PayoffDraft::Above { strike: s("4.255"), inclusive: false }, 100).unwrap_err().contains("decimals"));
        assert!(payoff_rule(&PayoffDraft::Categories { yes_values: vec![" ".into()] }, 100).is_err());
        assert_eq!(payoff_rule(&PayoffDraft::Categories { yes_values: vec!["Red".into()] }, 100).unwrap()["yes_values"], json!(["Red"]));
    }

    #[test]
    fn tickers_and_template_text() {
        assert!(ticker_ok("SX-BTCD-26OCT30-T100000.5"));
        for bad in ["SX", "sx-abc", "-ABC", "SX ABC", "SX_ABC", &"A".repeat(65)] {
            assert!(!ticker_ok(bad), "{bad}");
        }
        for t in ["Above <K>?", "{strike}", "Will <candidate> win", "x }"] {
            assert!(has_unresolved_text(t), "{t}");
        }
        for t in ["CPI < 3.4%", "a > b", "Will it be 2 < 3 and 4 > 1?", "plain"] {
            assert!(!has_unresolved_text(t), "{t}");
        }
        assert_eq!(ticker_date("SXF-HIGHNY-26OCT15").unwrap(), NaiveDate::from_ymd_opt(2026, 10, 15).unwrap());
        assert!(ticker_date("SX-FOO-BAR").is_none());
        assert!(ticker_date("SX-FOO-26XXX15").is_none());
    }

    #[test]
    fn every_error_rule_fires() {
        let cases: Vec<(&str, Mutator)> = vec![
            ("TICKER_FORMAT", Box::new(|d| d.ticker = "bad ticker".into())),
            ("UNRESOLVED_TEMPLATE_TEXT", Box::new(|d| d.question = Some("Above <K>?".into()))),
            ("MISSING_SOURCE", Box::new(|d| d.settlement_source = "  ".into())),
            ("TICK_SIZE", Box::new(|d| d.tick_size = 0)),
            ("PRICE_BAND", Box::new(|d| d.min_price_ticks = 0)),
            ("PRICE_BAND", Box::new(|d| { d.min_price_ticks = 50; d.max_price_ticks = 40 })),
            ("LIMITS", Box::new(|d| d.max_order_size = 0)),
            ("MISSING_QUESTION", Box::new(|d| d.question = Some("".into()))),
            ("BINARY_SHAPE", Box::new(|d| d.max_price_ticks = 98)),
            ("BINARY_SHAPE", Box::new(|d| d.multiplier_micro_per_display_unit = Some(5))),
            ("CLOSE_IN_PAST", Box::new(|d| d.close_at = now() - chrono::Duration::hours(1))),
            ("RESOLUTION_BEFORE_CLOSE", Box::new(|d| d.expected_resolution_at = d.close_at - chrono::Duration::hours(1))),
            ("OPEN_AFTER_CLOSE", Box::new(|d| d.open_at = Some(d.close_at + chrono::Duration::hours(1)))),
            ("RESERVED_SERIES", Box::new(|d| d.series_ticker = "XLSX-STANDARD".into())),
            ("STRIKE_PRECISION", Box::new(|d| d.payoff = Some(PayoffDraft::Above { strike: DecText("4.255".into()), inclusive: false }))),
        ];
        for (code, mutate) in cases {
            let mut d = binary();
            mutate(&mut d);
            let (f, r) = check_contract(&d, &ctx());
            assert!(errors(&f).contains(&code), "{code} did not fire: {f:?}");
            assert!(r.is_none(), "{code}");
        }
        let scalar_cases: Vec<(&str, Mutator)> = vec![
            ("MISSING_UNDERLYING", Box::new(|d| d.underlying = None)),
            ("SCALAR_SCALING_INVALID", Box::new(|d| d.multiplier_micro_per_display_unit = Some(150))),
            ("SCALAR_SCALING_INVALID", Box::new(|d| d.multiplier_micro_per_display_unit = None)),
            ("SCALAR_SCALING_INVALID", Box::new(|d| d.divider = Some(0))),
            ("PAYOFF_ON_SCALAR", Box::new(|d| d.payoff = Some(PayoffDraft::Categories { yes_values: vec!["a".into()] }))),
            ("PRICE_BAND", Box::new(|d| d.max_price_ticks = 1)),
        ];
        for (code, mutate) in scalar_cases {
            let mut d = future();
            mutate(&mut d);
            let (f, _) = check_contract(&d, &ctx());
            assert!(errors(&f).contains(&code), "{code} did not fire: {f:?}");
        }
        // A draft may close in the past; an open contract may not.
        let mut d = binary();
        d.state = InitialState::Draft;
        d.close_at = now() - chrono::Duration::hours(1);
        d.expected_resolution_at = d.close_at;
        assert!(!errors(&check_contract(&d, &ctx()).0).contains(&"CLOSE_IN_PAST"));
        // No event grid: a payoff cannot be converted.
        let (f, _) = check_contract(&binary(), &Ctx { now: now(), event_divider: None });
        assert!(errors(&f).contains(&"EVENT_GRID_MISSING"));
    }

    #[test]
    fn warnings_do_not_block_but_are_reported() {
        let mut d = binary();
        d.ticker = "SXF-WRONGPREFIX-26DEC15".into();
        d.meta.category = "Sport".into();
        let (f, r) = check_contract(&d, &ctx());
        assert!(errors(&f).is_empty());
        assert!(r.is_some());
        assert!(codes(&f).contains(&"TICKER_PREFIX") && codes(&f).contains(&"UNKNOWN_CATEGORY"));
        let mut d = binary();
        d.ticker = "SX-TEST-26DEC20".into(); // closes on the 15th
        assert!(codes(&check_contract(&d, &ctx()).0).contains(&"TICKER_DATE_MISMATCH"));
        let mut d = binary();
        d.ticker = "SX-TEST-26DEC14".into(); // the day before is allowed
        assert!(!codes(&check_contract(&d, &ctx()).0).contains(&"TICKER_DATE_MISMATCH"));
    }

    #[test]
    fn strictness_wording_is_checked() {
        let mut d = binary();
        d.payoff = Some(PayoffDraft::Above { strike: DecText("4.25".into()), inclusive: true });
        assert!(codes(&check_contract(&d, &ctx()).0).contains(&"STRICTNESS_UNSTATED"));
        d.question = Some("Will it be at or above 4.25?".into());
        assert!(!codes(&check_contract(&d, &ctx()).0).contains(&"STRICTNESS_UNSTATED"));
        d.payoff = Some(PayoffDraft::Above { strike: DecText("4.25".into()), inclusive: false });
        assert!(codes(&check_contract(&d, &ctx()).0).contains(&"STRICTNESS_UNSTATED"));
        d.question = Some("Will it be above 4.25?".into());
        assert!(!codes(&check_contract(&d, &ctx()).0).contains(&"STRICTNESS_UNSTATED"));
    }

    #[test]
    fn pairs_are_checked_together() {
        let mut b = binary();
        b.meta.pair_id = "P1".into();
        let mut f = future();
        f.meta.pair_id = "P1".into();
        assert!(check_batch(&[b.clone(), f.clone()]).is_empty());
        b.close_at = dt(16);
        b.settlement_source = "Another agency".into();
        let notes = check_batch(&[b.clone(), f.clone()]);
        let c = codes(&notes[&b.ticker]);
        assert!(c.contains(&"PAIR_NOT_COEXPIRING") && c.contains(&"PAIR_SOURCE_TEXT_DIFFERS"));
        // Strike 4.25 -> 425 ticks; the future's band is 1..=1000, so shrink it.
        let mut b2 = binary();
        b2.meta.pair_id = "P1".into();
        f.max_price_ticks = 400;
        let notes = check_batch(&[b2.clone(), f]);
        assert!(codes(&notes[&b2.ticker]).contains(&"BAND_DOES_NOT_CONTAIN_STRIKES"));
    }

    #[test]
    fn requests_parse_from_plain_json() {
        let req: BuildRequest = serde_json::from_value(json!({
            "contracts": [{
                "ticker": "SX-A-26DEC15", "event_ticker": "E", "series_ticker": "S", "kind": "BINARY",
                "question": "q", "tick_size": 1, "min_price_ticks": 1, "max_price_ticks": 99,
                "close_at": "2026-12-15T23:59:00Z", "expected_resolution_at": "2026-12-15T23:59:00Z",
                "settlement_source": "x",
                "payoff": {"type": "above", "strike": 4.25, "inclusive": true},
                "meta": {"category": "Economics"}
            }]
        })).unwrap();
        let c = &req.contracts[0];
        assert_eq!(c.max_order_size, 100_000);
        assert_eq!(c.payout_ticks, 100);
        assert_eq!(c.state, InitialState::Open);
        match c.payoff.as_ref().unwrap() {
            PayoffDraft::Above { strike, inclusive } => assert!(strike.0 == "4.25" && *inclusive),
            _ => panic!(),
        }
    }
}
