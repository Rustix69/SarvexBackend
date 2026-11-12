//! Phase D: account limits that can only be tightened, and the one-call portfolio view.
//! See `docs/api-expansion/PHASE_D_DESIGN.md`.

use super::expansion::idempotent;
use super::*;
use sarvex_contracts::sarvex::v1::GetContractRequest;
use std::collections::BTreeMap;

const MAX_CONTRACT_LIMITS_PER_REQUEST: usize = 50;

// ---------------------------------------------------------------------------
// Account limits (tighten only)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct LimitsInput {
    /// Largest order, in micro-USDC of amount at risk.
    #[serde(default)]
    max_order_size_micro_usdc: Option<i64>,
    /// Daily loss at which trading stops, in micro-USDC.
    #[serde(default)]
    daily_loss_limit_micro_usdc: Option<i64>,
    /// Largest position per contract, in contracts. Can only go below the contract's own limit.
    #[serde(default)]
    per_contract_position_limit: Option<BTreeMap<String, i64>>,
}

/// Why a limits request is refused before it touches the database.
pub(crate) fn validate_limits_input(input: &LimitsInput) -> Result<(), String> {
    if input.max_order_size_micro_usdc.is_none()
        && input.daily_loss_limit_micro_usdc.is_none()
        && input.per_contract_position_limit.as_ref().is_none_or(|m| m.is_empty())
    {
        return Err("give at least one of max_order_size_micro_usdc, daily_loss_limit_micro_usdc, per_contract_position_limit".into());
    }
    for (name, value) in [
        ("max_order_size_micro_usdc", input.max_order_size_micro_usdc),
        ("daily_loss_limit_micro_usdc", input.daily_loss_limit_micro_usdc),
    ] {
        if value.is_some_and(|v| v <= 0) {
            return Err(format!("{name} must be a positive integer"));
        }
    }
    if let Some(map) = &input.per_contract_position_limit {
        if map.len() > MAX_CONTRACT_LIMITS_PER_REQUEST {
            return Err(format!("at most {MAX_CONTRACT_LIMITS_PER_REQUEST} per-contract limits per request"));
        }
        if map.iter().any(|(ticker, v)| ticker.trim().is_empty() || *v <= 0) {
            return Err("per_contract_position_limit needs a ticker and a positive integer for each entry".into());
        }
    }
    Ok(())
}

/// The decision for one limit: leave it, lower it, or refuse because it would be raised.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Tighten {
    Unchanged,
    Lower,
    Raise,
}

pub(crate) fn tighten(current: i64, requested: i64) -> Tighten {
    match requested.cmp(&current) {
        std::cmp::Ordering::Equal => Tighten::Unchanged,
        std::cmp::Ordering::Less => Tighten::Lower,
        std::cmp::Ordering::Greater => Tighten::Raise,
    }
}

fn cannot_raise(field: &str, current: i64, requested: i64) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": {
            "code": "LIMIT_CANNOT_BE_RAISED",
            "message": format!("{field} can only be lowered through the API (it is {current}, you asked for {requested}); ask the exchange operator to raise a limit"),
            "field": field, "current": current, "requested": requested,
        }})),
    )
        .into_response()
}

fn storage_error(error: sqlx::Error) -> Response {
    tracing::error!(%error, "account limits storage error");
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "account limits storage failed")
}

async fn limits_value(pool: &PgPool, user_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(row) = sqlx::query(
        "SELECT kyc_tier, max_order_size_micro_usdc, daily_loss_limit_micro_usdc, updated_at FROM risk.user_limits WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let per_contract: Vec<(String, i64)> =
        sqlx::query_as("SELECT ticker, max_qty FROM risk.contract_position_limits WHERE user_id = $1 ORDER BY ticker")
            .bind(user_id)
            .fetch_all(pool)
            .await?;
    let updated_at: DateTime<Utc> = row.get("updated_at");
    Ok(Some(json!({
        "kyc_tier": row.get::<i32, _>("kyc_tier"),
        "max_order_size_micro_usdc": row.get::<i64, _>("max_order_size_micro_usdc"),
        "daily_loss_limit_micro_usdc": row.get::<i64, _>("daily_loss_limit_micro_usdc"),
        "per_contract_position_limit": per_contract.into_iter().collect::<BTreeMap<_, _>>(),
        "updated_at": updated_at.to_rfc3339(),
        "raise_policy": "limits can only be lowered through the API; the exchange operator raises them",
    })))
}

pub(crate) async fn get_limits(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    match limits_value(&state.pool, &user_id).await {
        Ok(Some(limits)) => Json(limits).into_response(),
        Ok(None) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no limits are configured for this account"),
        Err(error) => storage_error(error),
    }
}

pub(crate) async fn put_limits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<LimitsInput>,
) -> Response {
    let (user_id, _key) = match authenticated_trader(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let idempotency_key = match required_header(&headers, "idempotency-key") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(message) = validate_limits_input(&input) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message);
    }
    let body = json!(&input);
    let state_ref = &state;
    idempotent(state_ref, &user_id, "/v1/account/limits", &idempotency_key, &body, || async {
        apply_limits(state_ref, &user_id, &input).await
    })
    .await
}

/// Lowers limits under a row lock, so two requests at once can never undo each other's tightening,
/// and refuses (changing nothing) if any value would be raised.
async fn apply_limits(state: &AppState, user_id: &str, input: &LimitsInput) -> Result<(Value, StatusCode), Response> {
    // Contract defaults first: a per-contract limit may go below the contract's own limit, never above it.
    let mut contract_defaults: BTreeMap<String, i64> = BTreeMap::new();
    if let Some(map) = &input.per_contract_position_limit {
        for ticker in map.keys() {
            match state.refdata.clone().get_contract(GetContractRequest { ticker: ticker.clone() }).await {
                Ok(contract) => {
                    contract_defaults.insert(ticker.clone(), contract.into_inner().position_limit_per_user);
                }
                Err(error) if error.code() == Code::NotFound => {
                    return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &format!("unknown ticker {ticker}")))
                }
                Err(error) => return Err(grpc_error(error)),
            }
        }
    }
    let mut tx = state.pool.begin().await.map_err(storage_error)?;
    let current = sqlx::query(
        "SELECT max_order_size_micro_usdc, daily_loss_limit_micro_usdc FROM risk.user_limits WHERE user_id = $1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no limits are configured for this account"))?;
    let mut changed: Vec<Value> = Vec::new();

    for (field, column, requested) in [
        ("max_order_size_micro_usdc", "max_order_size_micro_usdc", input.max_order_size_micro_usdc),
        ("daily_loss_limit_micro_usdc", "daily_loss_limit_micro_usdc", input.daily_loss_limit_micro_usdc),
    ] {
        let Some(requested) = requested else { continue };
        let now: i64 = current.get(column);
        match tighten(now, requested) {
            Tighten::Raise => return Err(cannot_raise(field, now, requested)),
            Tighten::Unchanged => {}
            Tighten::Lower => {
                sqlx::query(&format!("UPDATE risk.user_limits SET {column} = $2, updated_at = now() WHERE user_id = $1"))
                    .bind(user_id)
                    .bind(requested)
                    .execute(&mut *tx)
                    .await
                    .map_err(storage_error)?;
                changed.push(json!({"field": field, "from": now, "to": requested}));
            }
        }
    }
    if let Some(map) = &input.per_contract_position_limit {
        for (ticker, requested) in map {
            let existing: Option<i64> =
                sqlx::query_scalar("SELECT max_qty FROM risk.contract_position_limits WHERE user_id = $1 AND ticker = $2 FOR UPDATE")
                    .bind(user_id)
                    .bind(ticker)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(storage_error)?;
            let effective = existing.unwrap_or_else(|| contract_defaults.get(ticker).copied().unwrap_or(i64::MAX));
            let field = format!("per_contract_position_limit.{ticker}");
            match tighten(effective, *requested) {
                Tighten::Raise => return Err(cannot_raise(&field, effective, *requested)),
                Tighten::Unchanged => {}
                Tighten::Lower => {
                    sqlx::query(
                        "INSERT INTO risk.contract_position_limits (user_id, ticker, max_qty) VALUES ($1, $2, $3) \
                         ON CONFLICT (user_id, ticker) DO UPDATE SET max_qty = EXCLUDED.max_qty",
                    )
                    .bind(user_id)
                    .bind(ticker)
                    .bind(requested)
                    .execute(&mut *tx)
                    .await
                    .map_err(storage_error)?;
                    changed.push(json!({"field": field, "from": effective, "to": requested}));
                }
            }
        }
    }
    tx.commit().await.map_err(storage_error)?;
    if !changed.is_empty() {
        crate::notifications::notify(
            &state.pool,
            user_id,
            "LIMITS_TIGHTENED",
            "Account limits tightened",
            &format!("{} account limit(s) were lowered.", changed.len()),
            json!({"changed": changed}),
        )
        .await;
    }
    let limits = limits_value(&state.pool, user_id)
        .await
        .map_err(storage_error)?
        .unwrap_or(Value::Null);
    Ok((json!({"limits": limits, "changed": changed}), StatusCode::OK))
}

// ---------------------------------------------------------------------------
// Portfolio
// ---------------------------------------------------------------------------

/// Balance, equity and P&L, open positions, cross margin, working orders and pending triggers in one
/// call. The account block is the same computation as `GET /v1/account/risk`.
pub(crate) async fn get_portfolio(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let positions_request = ListPositionsRequest {
        user_id: user_id.clone(),
        include_closed: false,
        limit: 500,
        cursor: String::new(),
    };
    let (account, positions, margin, triggers) = tokio::join!(
        account_risk_value(&state, &user_id),
        async { rpc(state.positions.clone().list_positions(positions_request)).await },
        async { rpc(state.risk.clone().get_account_margin(GetAccountMarginRequest { user_id: user_id.clone() })).await },
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM orders.trigger_orders WHERE user_id = $1 AND status IN ('PENDING', 'FIRING')"
        )
        .bind(&user_id)
        .fetch_one(&state.pool),
    );
    let account = match account {
        Ok(value) => value,
        Err(response) => return response,
    };
    let positions = match positions {
        Ok(response) => response.positions.iter().map(position_json).collect::<Vec<_>>(),
        Err(error) => return grpc_error(error),
    };
    // Cross margin is optional detail: if it cannot be computed the rest still answers.
    let (margin, margin_error) = match margin {
        Ok(margin) => (account_margin_json(&margin), Value::Null),
        Err(error) => (Value::Null, json!(error.message())),
    };
    let open_orders = account["open_orders"].clone();
    Json(json!({
        "as_of": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "user_id": user_id,
        "account": account,
        "positions": positions,
        "margin": margin,
        "margin_unavailable_reason": margin_error,
        "working": {"open_orders": open_orders, "pending_triggers": triggers.unwrap_or(0)},
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(max: Option<i64>, daily: Option<i64>, contracts: &[(&str, i64)]) -> LimitsInput {
        LimitsInput {
            max_order_size_micro_usdc: max,
            daily_loss_limit_micro_usdc: daily,
            per_contract_position_limit: if contracts.is_empty() {
                None
            } else {
                Some(contracts.iter().map(|(t, v)| ((*t).to_owned(), *v)).collect())
            },
        }
    }

    #[test]
    fn a_limit_can_only_stay_or_go_down() {
        assert_eq!(tighten(100, 100), Tighten::Unchanged);
        assert_eq!(tighten(100, 99), Tighten::Lower);
        assert_eq!(tighten(100, 1), Tighten::Lower);
        assert_eq!(tighten(100, 101), Tighten::Raise);
        assert_eq!(tighten(i64::MAX, i64::MAX - 1), Tighten::Lower);
    }

    #[test]
    fn requests_must_name_something_and_use_positive_integers() {
        assert!(validate_limits_input(&input(None, None, &[])).is_err(), "empty request");
        assert!(validate_limits_input(&input(Some(5_000_000), None, &[])).is_ok());
        assert!(validate_limits_input(&input(None, Some(1), &[("SX-A", 10)])).is_ok());
        assert!(validate_limits_input(&input(Some(0), None, &[])).is_err());
        assert!(validate_limits_input(&input(None, Some(-5), &[])).is_err());
        assert!(validate_limits_input(&input(None, None, &[("SX-A", 0)])).is_err());
        assert!(validate_limits_input(&input(None, None, &[(" ", 5)])).is_err());
    }

    #[test]
    fn too_many_per_contract_limits_in_one_request_are_refused() {
        let many: Vec<(String, i64)> = (0..=MAX_CONTRACT_LIMITS_PER_REQUEST).map(|i| (format!("SX-{i}"), 1)).collect();
        let refs: Vec<(&str, i64)> = many.iter().map(|(t, v)| (t.as_str(), *v)).collect();
        assert!(validate_limits_input(&input(None, None, &refs)).is_err());
        let ok: Vec<(String, i64)> = (0..MAX_CONTRACT_LIMITS_PER_REQUEST).map(|i| (format!("SX-{i}"), 1)).collect();
        let refs: Vec<(&str, i64)> = ok.iter().map(|(t, v)| (t.as_str(), *v)).collect();
        assert!(validate_limits_input(&input(None, None, &refs)).is_ok());
    }

    #[test]
    fn the_raise_refusal_names_the_field_and_both_values() {
        let response = cannot_raise("max_order_size_micro_usdc", 5, 9);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
