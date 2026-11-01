#![allow(clippy::result_large_err)]

mod event_settlement;
#[cfg(test)]
mod contract_settlement_it;
#[cfg(test)]
mod event_settlement_it;

use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use chrono::Utc;
use sarvex_contracts::sarvex::v1::{
    ledger_client::LedgerClient,
    oracle_client::OracleClient,
    position_client::PositionClient,
    ref_data_client::RefDataClient,
    settlement_server::{Settlement, SettlementServer},
    ContractKind, ContractState, GetContractRequest, GetResolutionRequest, GetSettlementRequest,
    LedgerEntry, ListPositionsByContractRequest, PostTransactionRequest, ResolutionStatus,
    EventSettlementResult, SettleContractRequest, SettleEventRequest, SettlementResult,
};
use sarvex_db::connect;
use sarvex_events::EventPublisher;
use sqlx::{postgres::PgPool, Row};
use std::{env, net::SocketAddr};
use tonic::{
    transport::{Channel, Endpoint, Server},
    Request, Response, Status,
};
use tower_http::{cors::CorsLayer, trace::TraceLayer};

#[derive(Clone)]
struct SettlementService {
    pool: PgPool,
    refdata: RefDataClient<Channel>,
    oracle: OracleClient<Channel>,
    positions: PositionClient<Channel>,
    ledger: LedgerClient<Channel>,
    publisher: Option<EventPublisher>,
    /// `PORTFOLIO_MARGIN_ENABLED`: PORTFOLIO events settle through `SettleEvent` and are
    /// refused by `SettleContract`. Off, the margin columns are never read.
    portfolio_enabled: bool,
}
#[derive(Clone)]
struct HealthState {
    pool: PgPool,
}

#[tokio::main]
async fn main() -> Result<()> {
    sarvex_runtime::init_tracing("settlement-svc");
    let pool = connect().await?;
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .context("settlement database readiness check failed")?;
    let refdata = RefDataClient::new(channel("REFDATA_ADDR", "http://127.0.0.1:50051")?);
    let oracle = OracleClient::new(channel("ORACLE_ADDR", "http://127.0.0.1:50057")?);
    let positions = PositionClient::new(channel("POSITION_ADDR", "http://127.0.0.1:50056")?);
    let ledger = LedgerClient::new(channel("LEDGER_ADDR", "http://127.0.0.1:50052")?);
    let publisher = match env::var("NATS_URL") {
        Ok(url) => Some(EventPublisher::connect(&url).await?),
        Err(_) => None,
    };
    let service = SettlementService {
        pool: pool.clone(),
        refdata,
        oracle,
        positions,
        ledger,
        publisher,
        portfolio_enabled: env::var("PORTFOLIO_MARGIN_ENABLED")
            .map(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false),
    };
    let grpc_addr: SocketAddr = format!(
        "0.0.0.0:{}",
        env::var("GRPC_PORT").unwrap_or_else(|_| "50058".into())
    )
    .parse()?;
    let http_addr: SocketAddr = format!(
        "0.0.0.0:{}",
        env::var("HTTP_PORT").unwrap_or_else(|_| "8089".into())
    )
    .parse()?;
    let http = tokio::spawn(run_http(http_addr, HealthState { pool }));
    let grpc = tokio::spawn(
        Server::builder()
            .add_service(SettlementServer::new(service))
            .serve_with_shutdown(grpc_addr, shutdown_signal()),
    );
    tokio::select! { result = http => result??, result = grpc => result?? }
    Ok(())
}

fn channel(name: &str, default: &str) -> Result<Channel> {
    Ok(
        Endpoint::from_shared(env::var(name).unwrap_or_else(|_| default.to_owned()))?
            .connect_lazy(),
    )
}
async fn run_http(addr: SocketAddr, state: HealthState) -> Result<()> {
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
async fn healthz() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({"status":"ok","service":"settlement-svc"})),
    )
}
async fn readyz(State(state): State<HealthState>) -> impl IntoResponse {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({"status":"ready","service":"settlement-svc"})),
        ),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status":"not_ready","error":error.to_string()})),
        ),
    }
}

#[tonic::async_trait]
impl Settlement for SettlementService {
    async fn settle_contract(
        &self,
        request: Request<SettleContractRequest>,
    ) -> Result<Response<SettlementResult>, Status> {
        let input = request.into_inner();
        let ticker = require_text(&input.ticker, "ticker")?;
        let contract = self
            .refdata
            .clone()
            .get_contract(GetContractRequest {
                ticker: ticker.clone(),
            })
            .await
            .map_err(internal)?
            .into_inner();
        if contract.close_global_seq == 0 {
            return Err(Status::failed_precondition(
                "contract has no close sequence",
            ));
        }
        if !matches!(
            ContractState::try_from(contract.state),
            Ok(ContractState::Closed | ContractState::Resolving | ContractState::Settled)
        ) {
            return Err(Status::failed_precondition(
                "contract is not closed or resolving",
            ));
        }
        if !input.event_ticker.is_empty() && input.event_ticker != contract.event_ticker {
            return Err(Status::invalid_argument(
                "event_ticker does not belong to contract",
            ));
        }
        if self.portfolio_enabled {
            let model: Option<String> =
                sqlx::query_scalar("SELECT margin_model FROM refdata.events WHERE event_ticker=$1")
                    .bind(&contract.event_ticker)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(internal)?;
            if model.as_deref() == Some("PORTFOLIO") {
                return Err(Status::failed_precondition(
                    "this contract belongs to a PORTFOLIO event; use SettleEvent",
                ));
            }
        }
        let existing = self.existing_settlement(&ticker).await.map_err(internal)?;
        if let Some(existing) = &existing {
            if existing.status == "COMPLETED" {
                return Ok(Response::new(existing.result.clone()));
            }
        }
        self.check_prerequisites(&ticker, contract.close_global_seq)
            .await?;
        let resolution = self
            .oracle
            .clone()
            .get_resolution(GetResolutionRequest {
                event_ticker: if input.event_ticker.is_empty() {
                    contract.event_ticker.clone()
                } else {
                    input.event_ticker.clone()
                },
            })
            .await
            .map_err(internal)?
            .into_inner();
        if ResolutionStatus::try_from(resolution.status).ok() != Some(ResolutionStatus::Finalized) {
            return Err(Status::failed_precondition(
                "oracle resolution is not finalized",
            ));
        }
        // Page through every holder. No `min_global_seq` filter: a position's last fill always precedes
        // `close_global_seq`, so that filter would exclude everyone; freshness is checked in check_prerequisites.
        let mut positions = Vec::new();
        let mut cursor = String::new();
        loop {
            let page = self
                .positions
                .clone()
                .list_positions_by_contract(ListPositionsByContractRequest {
                    ticker: ticker.clone(),
                    include_closed: true,
                    limit: 500,
                    cursor: cursor.clone(),
                    min_global_seq: 0,
                })
                .await
                .map_err(internal)?
                .into_inner();
            positions.extend(page.positions);
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        let numeric = if resolution.categorical_value.is_empty() {
            resolution.numeric_value
        } else {
            0
        };
        let mut payouts = Vec::with_capacity(positions.len());
        for position in positions {
            let payout = compute_payout(
                &contract,
                &resolution.categorical_value,
                numeric,
                position.net_qty,
            )?;
            payouts.push((position.user_id, position.net_qty, payout));
        }
        let payout_total: i64 = payouts
            .iter()
            .try_fold(0_i64, |sum, (_, _, value)| sum.checked_add(*value))
            .ok_or_else(|| Status::failed_precondition("payout total overflow"))?;
        let escrow = existing
            .as_ref()
            .map(|value| value.escrow_snapshot)
            .filter(|value| *value > 0)
            .unwrap_or(self.house_balance(&ticker).await.map_err(internal)?);
        self.create_intents(
            &ticker,
            &contract.event_ticker,
            contract.close_global_seq,
            numeric,
            &resolution.categorical_value,
            winner_payout(&contract, &resolution.categorical_value),
            escrow,
            &payouts,
        )
        .await?;
        self.post_payouts(&ticker).await?;
        if escrow < payout_total {
            return Err(Status::failed_precondition(
                "ledger escrow is below required payouts",
            ));
        }
        let remainder = escrow - payout_total;
        if remainder > 0 {
            self.post_sweep(&ticker, remainder).await?;
        }
        sqlx::query("UPDATE settlement.settlements SET total_payout_micro_usdc=$2,positions_settled=$3,positions_source_global_seq=$4,rounding_sweep_tx_id=COALESCE(rounding_sweep_tx_id,$5),status='COMPLETED',completed_at=now() WHERE ticker=$1")
            .bind(&ticker).bind(payout_total).bind(payouts.len() as i32).bind(contract.close_global_seq as i64).bind(if remainder > 0 { Some(format!("sweep:{ticker}")) } else { None::<String> }).execute(&self.pool).await.map_err(internal)?;
        sqlx::query("UPDATE refdata.contracts SET state='SETTLED'::refdata.contract_state,updated_at=now() WHERE ticker=$1 AND state <> 'SETTLED'::refdata.contract_state").bind(&ticker).execute(&self.pool).await.map_err(internal)?;
        let result = SettlementResult {
            ticker: ticker.clone(),
            settled_at: Some(prost_types::Timestamp {
                seconds: Utc::now().timestamp(),
                nanos: 0,
            }),
            winner_payout_per_contract_micro_usdc: winner_payout(
                &contract,
                &resolution.categorical_value,
            ),
            total_payout_micro_usdc: payout_total,
            positions_settled: payouts.len() as i32,
        };
        if let Some(publisher) = &self.publisher {
            let _ = publisher.publish(format!("settlement.completed.{ticker}"), serde_json::to_vec(&serde_json::json!({"ticker":ticker,"total_payout_micro_usdc":payout_total})).unwrap_or_default()).await;
        }
        Ok(Response::new(result))
    }

    async fn settle_event(
        &self,
        request: Request<SettleEventRequest>,
    ) -> Result<Response<EventSettlementResult>, Status> {
        if !self.portfolio_enabled {
            return Err(Status::failed_precondition(
                "cross margin is not enabled (PORTFOLIO_MARGIN_ENABLED)",
            ));
        }
        let event_ticker = require_text(&request.into_inner().event_ticker, "event_ticker")?;
        let resolution = self
            .oracle
            .clone()
            .get_resolution(GetResolutionRequest {
                event_ticker: event_ticker.clone(),
            })
            .await
            .map_err(internal)?
            .into_inner();
        if ResolutionStatus::try_from(resolution.status).ok() != Some(ResolutionStatus::Finalized) {
            return Err(Status::failed_precondition(
                "oracle resolution is not finalized",
            ));
        }
        let outcome = if resolution.categorical_value.is_empty() {
            sarvex_domain::margin::Outcome::Numeric(resolution.numeric_value)
        } else {
            sarvex_domain::margin::Outcome::Category(resolution.categorical_value.clone())
        };
        let result =
            event_settlement::settle_event(&self.pool, &self.ledger, &event_ticker, outcome)
                .await?;
        if let Some(publisher) = &self.publisher {
            let _ = publisher
                .publish(
                    format!("settlement.event.completed.{event_ticker}"),
                    serde_json::to_vec(&serde_json::json!({
                        "event_ticker": event_ticker,
                        "accounts_settled": result.accounts_settled,
                        "total_credits_micro_usdc": result.total_credits_micro_usdc,
                    }))
                    .unwrap_or_default(),
                )
                .await;
        }
        Ok(Response::new(result))
    }

    async fn get_settlement(
        &self,
        request: Request<GetSettlementRequest>,
    ) -> Result<Response<SettlementResult>, Status> {
        let ticker = require_text(&request.into_inner().ticker, "ticker")?;
        let row = sqlx::query("SELECT total_payout_micro_usdc,positions_settled,winner_payout_per_contract_micro_usdc,completed_at FROM settlement.settlements WHERE ticker=$1 AND status='COMPLETED'").bind(&ticker).fetch_optional(&self.pool).await.map_err(internal)?.ok_or_else(|| Status::not_found("settlement not found"))?;
        let completed = row.get::<chrono::DateTime<Utc>, _>("completed_at");
        Ok(Response::new(SettlementResult {
            ticker,
            settled_at: Some(prost_types::Timestamp {
                seconds: completed.timestamp(),
                nanos: completed.timestamp_subsec_nanos() as i32,
            }),
            winner_payout_per_contract_micro_usdc: row.get("winner_payout_per_contract_micro_usdc"),
            total_payout_micro_usdc: row.get("total_payout_micro_usdc"),
            positions_settled: row.get("positions_settled"),
        }))
    }
}

impl SettlementService {
    async fn check_prerequisites(&self, ticker: &str, close_seq: u64) -> Result<(), Status> {
        let unposted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders.fills WHERE ticker=$1 AND global_seq <= $2 AND posted=FALSE").bind(ticker).bind(close_seq as i64).fetch_one(&self.pool).await.map_err(internal)?;
        if unposted != 0 {
            return Err(Status::failed_precondition(
                "fills are not durably posted to ledger",
            ));
        }
        let active: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders.orders WHERE ticker=$1 AND status IN ('PENDING','OPEN','PARTIAL')").bind(ticker).fetch_one(&self.pool).await.map_err(internal)?;
        if active != 0 {
            return Err(Status::failed_precondition("active orders remain"));
        }
        let max_fill: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(global_seq),0) FROM orders.fills WHERE ticker=$1 AND global_seq <= $2").bind(ticker).bind(close_seq as i64).fetch_one(&self.pool).await.map_err(internal)?;
        let position_seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(last_global_seq),0) FROM position.consumer_offsets WHERE stream_name='exec.fills.*'").fetch_one(&self.pool).await.map_err(internal)?;
        if position_seq < max_fill {
            return Err(Status::failed_precondition(
                "position consumer has not caught up to fills",
            ));
        }
        Ok(())
    }
    async fn existing_settlement(&self, ticker: &str) -> Result<Option<ExistingSettlement>> {
        let row = sqlx::query("SELECT status,ticker,completed_at,winner_payout_per_contract_micro_usdc,total_payout_micro_usdc,positions_settled,escrow_snapshot_micro_usdc FROM settlement.settlements WHERE ticker=$1").bind(ticker).fetch_optional(&self.pool).await?;
        Ok(row.map(|row| ExistingSettlement {
            status: row.get("status"),
            result: SettlementResult {
                ticker: row.get("ticker"),
                settled_at: row
                    .get::<Option<chrono::DateTime<Utc>>, _>("completed_at")
                    .map(|v| prost_types::Timestamp {
                        seconds: v.timestamp(),
                        nanos: v.timestamp_subsec_nanos() as i32,
                    }),
                winner_payout_per_contract_micro_usdc: row
                    .get("winner_payout_per_contract_micro_usdc"),
                total_payout_micro_usdc: row.get("total_payout_micro_usdc"),
                positions_settled: row.get("positions_settled"),
            },
            escrow_snapshot: row.get("escrow_snapshot_micro_usdc"),
        }))
    }
    #[allow(clippy::too_many_arguments)]
    async fn create_intents(
        &self,
        ticker: &str,
        event: &str,
        close_seq: u64,
        numeric: i64,
        category: &str,
        winner: i64,
        escrow: i64,
        payouts: &[(String, i64, i64)],
    ) -> Result<(), Status> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        sqlx::query("INSERT INTO settlement.settlements (ticker,event_ticker,numeric_value,categorical_value,winner_payout_per_contract_micro_usdc,close_global_seq,escrow_snapshot_micro_usdc,status) VALUES ($1,$2,$3,NULLIF($4,''),$5,$6,$7,'POSTING') ON CONFLICT (ticker) DO UPDATE SET status=CASE WHEN settlement.settlements.status='COMPLETED' THEN settlement.settlements.status ELSE 'POSTING' END").bind(ticker).bind(event).bind(numeric).bind(category).bind(winner).bind(close_seq as i64).bind(escrow).execute(&mut *tx).await.map_err(internal)?;
        for (user, qty, payout) in payouts {
            sqlx::query("INSERT INTO settlement.settlement_payouts (ticker,user_id,position_qty,payout_micro_usdc,idempotency_key) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (idempotency_key) DO NOTHING").bind(ticker).bind(user).bind(*qty).bind(*payout).bind(format!("settlement:{ticker}:{user}")).execute(&mut *tx).await.map_err(internal)?;
        }
        tx.commit().await.map_err(internal)
    }
    async fn post_payouts(&self, ticker: &str) -> Result<(), Status> {
        let rows = sqlx::query("SELECT id,user_id,payout_micro_usdc,idempotency_key FROM settlement.settlement_payouts WHERE ticker=$1 AND status='PENDING' ORDER BY id").bind(ticker).fetch_all(&self.pool).await.map_err(internal)?;
        for row in rows {
            let amount: i64 = row.get("payout_micro_usdc");
            let tx_id = if amount > 0 {
                let mut ledger = self.ledger.clone();
                ledger
                    .post_transaction(PostTransactionRequest {
                        idempotency_key: row.get("idempotency_key"),
                        reason_code: "SETTLEMENT_PAYOUT".into(),
                        entries: vec![
                            LedgerEntry {
                                account_code: format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}"),
                                direction: "DR".into(),
                                amount_micro_usdc: amount,
                                memo: "settlement payout".into(),
                            },
                            LedgerEntry {
                                account_code: format!(
                                    "LIAB:USER:{}:CASH",
                                    row.get::<String, _>("user_id")
                                ),
                                direction: "CR".into(),
                                amount_micro_usdc: amount,
                                memo: "settlement payout".into(),
                            },
                        ],
                        metadata: None,
                    })
                    .await
                    .map_err(internal)?
                    .into_inner()
                    .tx_id
            } else {
                String::new()
            };
            sqlx::query("UPDATE settlement.settlement_payouts SET status='POSTED',ledger_tx_id=NULLIF($2,''),posted_at=now() WHERE id=$1").bind(row.get::<i64,_>("id")).bind(tx_id).execute(&self.pool).await.map_err(internal)?;
        }
        Ok(())
    }
    async fn house_balance(&self, ticker: &str) -> Result<i64> {
        let code = format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}");
        Ok(sqlx::query_scalar("SELECT COALESCE((SELECT e.running_balance_micro_usdc FROM ledger.entries e JOIN ledger.accounts a ON a.account_id=e.account_id WHERE a.account_code=$1 ORDER BY e.entry_id DESC LIMIT 1),0)").bind(code).fetch_one(&self.pool).await?)
    }
    async fn post_sweep(&self, ticker: &str, amount: i64) -> Result<(), Status> {
        let mut ledger = self.ledger.clone();
        ledger
            .post_transaction(PostTransactionRequest {
                idempotency_key: format!("sweep:{ticker}"),
                reason_code: "SETTLEMENT_ROUNDING_SWEEP".into(),
                entries: vec![
                    LedgerEntry {
                        account_code: format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}"),
                        direction: "DR".into(),
                        amount_micro_usdc: amount,
                        memo: "settlement rounding sweep".into(),
                    },
                    LedgerEntry {
                        account_code: "REVENUE:SETTLEMENT_ROUNDING".into(),
                        direction: "CR".into(),
                        amount_micro_usdc: amount,
                        memo: "settlement rounding sweep".into(),
                    },
                ],
                metadata: None,
            })
            .await
            .map_err(internal)?;
        Ok(())
    }
}

struct ExistingSettlement {
    status: String,
    result: SettlementResult,
    escrow_snapshot: i64,
}
fn compute_payout(
    contract: &sarvex_contracts::sarvex::v1::Contract,
    category: &str,
    numeric: i64,
    qty: i64,
) -> Result<i64, Status> {
    if qty == 0 {
        return Ok(0);
    }
    let payout = if contract.kind == ContractKind::Binary as i32 {
        let yes = binary_resolves_yes(contract, category, numeric)?;
        let winning = if yes { qty.max(0) } else { (-qty).max(0) };
        i128::from(winning).checked_mul(i128::from(binary_unit_payout_micro(contract)))
    } else {
        sarvex_domain::scalar_payout_micro(
            qty,
            numeric,
            contract.lower_bound_ticks,
            contract.upper_bound_ticks,
            contract.tick_value_micro,
        )
        .ok()
        .map(i128::from)
    }
    .ok_or_else(|| Status::failed_precondition("settlement payout overflow"))?;
    payout
        .try_into()
        .map_err(|_| Status::failed_precondition("settlement payout exceeds int64"))
}
/// Settlement value of one winning binary: `payout_ticks` (default 100 = 1 USDC) at 10,000
/// micro-USDC per tick. `multiplier_micro_usdc` is NULL/0 on binaries and is not used here.
fn binary_unit_payout_micro(contract: &sarvex_contracts::sarvex::v1::Contract) -> i64 {
    let ticks = if contract.payout_ticks > 0 {
        contract.payout_ticks
    } else {
        sarvex_domain::margin::DEFAULT_BINARY_PAYOUT_TICKS
    };
    ticks.saturating_mul(sarvex_domain::margin::BINARY_TICK_VALUE_MICRO)
}

/// Decides whether a binary resolved YES. A `payoff_rule` (strike range or category set) is
/// authoritative; contracts without one keep the legacy rule (category "YES" or numeric > 0).
fn binary_resolves_yes(
    contract: &sarvex_contracts::sarvex::v1::Contract,
    category: &str,
    numeric: i64,
) -> Result<bool, Status> {
    let Some(rule) = contract
        .payoff_rule
        .as_ref()
        .filter(|rule| !rule.fields.is_empty())
    else {
        return Ok(category.eq_ignore_ascii_case("YES") || numeric > 0);
    };
    let json = struct_to_json(rule);
    let payoff = sarvex_domain::margin::listing::parse_payoff_rule(&json, contract.payout_ticks.max(1))
        .map_err(|error| Status::failed_precondition(format!("invalid payoff_rule: {error}")))?;
    let outcome = if category.is_empty() {
        sarvex_domain::margin::Outcome::Numeric(numeric)
    } else {
        sarvex_domain::margin::Outcome::Category(category.to_owned())
    };
    payoff
        .value_at(&outcome)
        .map(|value| value > 0)
        .map_err(|error| Status::failed_precondition(error.to_string()))
}

fn struct_to_json(value: &prost_types::Struct) -> serde_json::Value {
    fn convert(value: &prost_types::Value) -> serde_json::Value {
        use prost_types::value::Kind;
        match &value.kind {
            None | Some(Kind::NullValue(_)) => serde_json::Value::Null,
            Some(Kind::BoolValue(v)) => serde_json::Value::Bool(*v),
            Some(Kind::NumberValue(v)) if v.fract() == 0.0 && v.abs() < 9.0e15 => {
                serde_json::Value::from(*v as i64)
            }
            Some(Kind::NumberValue(v)) => serde_json::Number::from_f64(*v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Some(Kind::StringValue(v)) => serde_json::Value::String(v.clone()),
            Some(Kind::ListValue(list)) => {
                serde_json::Value::Array(list.values.iter().map(convert).collect())
            }
            Some(Kind::StructValue(inner)) => struct_to_json(inner),
        }
    }
    serde_json::Value::Object(
        value
            .fields
            .iter()
            .map(|(key, value)| (key.clone(), convert(value)))
            .collect(),
    )
}

fn winner_payout(contract: &sarvex_contracts::sarvex::v1::Contract, _category: &str) -> i64 {
    if contract.kind == ContractKind::Binary as i32 {
        binary_unit_payout_micro(contract)
    } else {
        0
    }
}
fn require_text(value: &str, name: &str) -> Result<String, Status> {
    if value.trim().is_empty() {
        Err(Status::invalid_argument(format!("{name} is required")))
    } else {
        Ok(value.to_owned())
    }
}
fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_payout_is_integer_and_directional() {
        let contract = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Binary as i32,
            multiplier_micro_usdc: 1_000_000,
            ..Default::default()
        };
        assert_eq!(compute_payout(&contract, "YES", 0, 3).unwrap(), 3_000_000);
        assert_eq!(compute_payout(&contract, "YES", 0, -3).unwrap(), 0);
    }
    fn rule(json: serde_json::Value) -> prost_types::Struct {
        fn convert(value: &serde_json::Value) -> prost_types::Value {
            use prost_types::value::Kind;
            prost_types::Value {
                kind: Some(match value {
                    serde_json::Value::Null => Kind::NullValue(0),
                    serde_json::Value::Bool(v) => Kind::BoolValue(*v),
                    serde_json::Value::Number(v) => Kind::NumberValue(v.as_f64().unwrap()),
                    serde_json::Value::String(v) => Kind::StringValue(v.clone()),
                    serde_json::Value::Array(v) => Kind::ListValue(prost_types::ListValue {
                        values: v.iter().map(convert).collect(),
                    }),
                    serde_json::Value::Object(_) => Kind::StructValue(to_struct(value)),
                }),
            }
        }
        fn to_struct(value: &serde_json::Value) -> prost_types::Struct {
            prost_types::Struct {
                fields: value
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), convert(v)))
                    .collect(),
            }
        }
        to_struct(&json)
    }

    #[test]
    fn binary_winners_are_paid_even_when_multiplier_is_zero() {
        let contract = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Binary as i32,
            multiplier_micro_usdc: 0,
            ..Default::default()
        };
        assert_eq!(winner_payout(&contract, "YES"), 1_000_000);
        assert_eq!(compute_payout(&contract, "YES", 0, 4).unwrap(), 4_000_000);
        assert_eq!(compute_payout(&contract, "YES", 0, -4).unwrap(), 0);
        assert_eq!(compute_payout(&contract, "NO", 0, -4).unwrap(), 4_000_000);
        let custom = sarvex_contracts::sarvex::v1::Contract {
            payout_ticks: 200,
            ..contract
        };
        assert_eq!(compute_payout(&custom, "YES", 0, 1).unwrap(), 2_000_000);
    }

    #[test]
    fn strike_range_decides_yes_for_numeric_resolution() {
        // "CPI > 3.40%" is lo = 341, hi = open.
        let contract = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Binary as i32,
            payout_ticks: 100,
            payoff_rule: Some(rule(serde_json::json!({"type":"range","lo":341,"hi":null}))),
            ..Default::default()
        };
        assert_eq!(compute_payout(&contract, "", 340, 2).unwrap(), 0);
        assert_eq!(compute_payout(&contract, "", 341, 2).unwrap(), 2_000_000);
        assert_eq!(compute_payout(&contract, "", 340, -2).unwrap(), 2_000_000);
        assert_eq!(compute_payout(&contract, "", 500, -2).unwrap(), 0);
    }

    #[test]
    fn category_set_decides_yes_for_categorical_resolution() {
        let contract = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Binary as i32,
            payout_ticks: 100,
            payoff_rule: Some(rule(
                serde_json::json!({"type":"categories","yes_values":["HIKE_25"]}),
            )),
            ..Default::default()
        };
        assert_eq!(compute_payout(&contract, "HIKE_25", 0, 3).unwrap(), 3_000_000);
        assert_eq!(compute_payout(&contract, "HOLD", 0, 3).unwrap(), 0);
        assert_eq!(compute_payout(&contract, "HOLD", 0, -3).unwrap(), 3_000_000);
    }

    #[test]
    fn scalar_payout_clamps_resolution_to_bounds() {
        let contract = sarvex_contracts::sarvex::v1::Contract {
            kind: ContractKind::Scalar as i32,
            lower_bound_ticks: 10,
            upper_bound_ticks: 20,
            tick_value_micro: 100,
            ..Default::default()
        };
        assert_eq!(compute_payout(&contract, "", 30, 2).unwrap(), 2_000);
        assert_eq!(compute_payout(&contract, "", 0, -2).unwrap(), 2_000);
    }
}
