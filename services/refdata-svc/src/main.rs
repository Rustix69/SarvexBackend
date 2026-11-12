use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Json, Router};
use chrono::{DateTime, Utc};
use prost_types::{value::Kind, ListValue, Struct, Timestamp, Value};
use sarvex_contracts::sarvex::v1::{
    ref_data_server::{RefData, RefDataServer},
    Contract, Event, GetContractRequest, GetEventRequest, ListContractsRequest,
    ListContractsResponse, ListEventsRequest, ListEventsResponse, ListSeriesRequest,
    ListSeriesResponse, Series, TransitionStateRequest, UpsertContractRequest,
};
use sarvex_db::connect;
use sarvex_me_client::{MeCoreClient, MeCoreError};
use serde_json::Value as JsonValue;
use sqlx::{postgres::PgPool, QueryBuilder, Row};
use std::{env, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;
use tonic::{transport::Server, Request, Response, Status};
use tower_http::{cors::CorsLayer, trace::TraceLayer};

#[derive(Clone)]
struct AppState {
    pool: PgPool,
}

#[derive(Clone)]
struct RefDataService {
    pool: PgPool,
    me: MeCoreClient,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let pool = connect().await?;
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .context("refdata database readiness check failed")?;

    let grpc_port = env::var("GRPC_PORT").unwrap_or_else(|_| "50051".to_owned());
    let http_port = env::var("HTTP_PORT").unwrap_or_else(|_| "8080".to_owned());
    let grpc_addr: SocketAddr = format!("0.0.0.0:{grpc_port}").parse()?;
    let http_addr: SocketAddr = format!("0.0.0.0:{http_port}").parse()?;
    let me_addr = env::var("ME_CORE_ADDR").unwrap_or_else(|_| "http://127.0.0.1:50054".to_owned());
    let me_timeout_ms = env::var("ME_CORE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(3000);
    let me = MeCoreClient::connect_lazy(me_addr, Duration::from_millis(me_timeout_ms))
        .context("invalid ME_CORE_ADDR")?;
    let reconcile_secs = env::var("CLOSE_RECONCILE_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30)
        .max(1);
    let grpc_service = RefDataService {
        pool: pool.clone(),
        me: me.clone(),
    };
    tokio::spawn(run_close_reconciler(
        pool.clone(),
        me,
        Duration::from_secs(reconcile_secs),
    ));
    let http_state = AppState { pool };

    let http = tokio::spawn(async move { run_http(http_addr, http_state).await });
    let grpc = tokio::spawn(async move {
        Server::builder()
            .add_service(RefDataServer::new(grpc_service))
            .serve_with_shutdown(grpc_addr, shutdown_signal())
            .await
            .context("refdata gRPC server failed")
    });

    tokio::select! {
        result = http => result??,
        result = grpc => result??,
    }
    Ok(())
}

async fn run_http(addr: SocketAddr, state: AppState) -> Result<()> {
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());
    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn healthz() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({ "status": "ok", "service": "refdata-svc" })),
    )
}

async fn readyz(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "ready", "service": "refdata-svc" })),
        ),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "status": "not_ready", "error": error.to_string() })),
        ),
    }
}

/// What to do with the matching engine's answer to `CloseBook`.
#[derive(Debug, PartialEq, Eq)]
enum CloseOutcome {
    /// The book was closed now; this is its exact closing sequence.
    Closed(i64),
    /// The book was already closed (for example by an earlier attempt whose
    /// result was lost); the exact sequence is unknown, so use the engine's
    /// current sequence, which is never lower and so is the safe bound.
    AlreadyClosed,
    /// The engine has no book for this ticker; nothing to record.
    NoBook,
}

fn classify_close_error(error: &MeCoreError) -> Option<CloseOutcome> {
    match error {
        MeCoreError::Status(status) if status.code() == tonic::Code::NotFound => {
            match status.message() {
                "BOOK_ALREADY_CLOSED" => Some(CloseOutcome::AlreadyClosed),
                "BOOK_NOT_FOUND" => Some(CloseOutcome::NoBook),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Closes the contract's book in me-core and stores `close_global_seq`.
/// Settlement refuses to run until this value exists.
async fn record_close_seq(pool: &PgPool, me: &MeCoreClient, ticker: &str) -> Result<()> {
    let seq = match me.close_book(ticker).await {
        Ok(response) => CloseOutcome::Closed(response.close_global_seq as i64),
        Err(error) => classify_close_error(&error).ok_or_else(|| anyhow::anyhow!("{error}"))?,
    };
    let seq = match seq {
        CloseOutcome::Closed(seq) => seq,
        CloseOutcome::AlreadyClosed => {
            let snapshot = me
                .get_book_snapshot(ticker, 1)
                .await
                .map_err(|error| anyhow::anyhow!("snapshot after already-closed book: {error}"))?;
            tracing::warn!(ticker, seq = snapshot.seq, "book was already closed; recording the engine's current sequence as the close bound");
            snapshot.seq as i64
        }
        CloseOutcome::NoBook => {
            tracing::warn!(ticker, "no book in the matching engine; nothing to record");
            return Ok(());
        }
    };
    sqlx::query("UPDATE refdata.contracts SET close_global_seq = $2, updated_at = now() WHERE ticker = $1 AND COALESCE(close_global_seq, 0) = 0")
        .bind(ticker)
        .bind(seq)
        .execute(pool)
        .await?;
    tracing::info!(ticker, close_global_seq = seq, "recorded close sequence");
    Ok(())
}

/// Contracts can be closed by SQL (the expiry cron) or by `TransitionState`.
/// Either way this loop makes sure the book is closed and the sequence stored.
async fn run_close_reconciler(pool: PgPool, me: MeCoreClient, every: Duration) {
    loop {
        match sqlx::query("SELECT ticker FROM refdata.contracts WHERE state::text IN ('CLOSED','RESOLVING') AND COALESCE(close_global_seq, 0) = 0 ORDER BY ticker LIMIT 100")
            .fetch_all(&pool)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    let ticker: String = row.get(0);
                    if let Err(error) = record_close_seq(&pool, &me, &ticker).await {
                        tracing::warn!(ticker = %ticker, error = %error, "close sequence reconcile failed; will retry");
                    }
                }
            }
            Err(error) => tracing::warn!(error = %error, "close reconciler query failed"),
        }
        tokio::time::sleep(every).await;
    }
}

#[tonic::async_trait]
impl RefData for RefDataService {
    async fn get_contract(
        &self,
        request: Request<GetContractRequest>,
    ) -> Result<Response<Contract>, Status> {
        let ticker = request.into_inner().ticker;
        let row = sqlx::query(CONTRACT_SELECT)
            .bind(&ticker)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        match row {
            Some(row) => Ok(Response::new(contract_from_row(&row))),
            None => Err(Status::not_found("contract not found")),
        }
    }

    async fn list_contracts(
        &self,
        request: Request<ListContractsRequest>,
    ) -> Result<Response<ListContractsResponse>, Status> {
        let request = request.into_inner();
        let limit = request.limit.clamp(1, 200) as i64;
        let mut query = QueryBuilder::new(CONTRACT_SELECT_BASE);
        let mut has_where = false;
        if request.state != 0 {
            let state = contract_state_name(request.state)
                .ok_or_else(|| Status::invalid_argument("invalid contract state"))?;
            query.push(" WHERE state::text = ").push_bind(state);
            has_where = true;
        }
        if !request.series_ticker.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("series_ticker = ")
                .push_bind(request.series_ticker.trim().to_owned());
            has_where = true;
        }
        if request.kind != 0 {
            let kind = contract_kind_name(request.kind)
                .ok_or_else(|| Status::invalid_argument("invalid contract kind"))?;
            query.push(if has_where { " AND " } else { " WHERE " });
            query.push("kind::text = ").push_bind(kind);
            has_where = true;
        }
        if !request.event_ticker.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("event_ticker = ")
                .push_bind(request.event_ticker.trim().to_owned());
            has_where = true;
        }
        if !request.underlying.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("underlying ILIKE ")
                .push_bind(format!("%{}%", request.underlying.trim()));
            has_where = true;
        }
        if !request.category.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("settlement_rule->>'category' = ")
                .push_bind(request.category.trim().to_owned());
            has_where = true;
        }
        if let Some(value) = request
            .expected_resolution_from
            .as_ref()
            .and_then(timestamp_to_datetime)
        {
            query.push(if has_where { " AND " } else { " WHERE " });
            query.push("expected_resolution_at >= ").push_bind(value);
            has_where = true;
        }
        if let Some(value) = request
            .expected_resolution_to
            .as_ref()
            .and_then(timestamp_to_datetime)
        {
            query.push(if has_where { " AND " } else { " WHERE " });
            query.push("expected_resolution_at <= ").push_bind(value);
            has_where = true;
        }
        if !request.cursor.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("ticker > ")
                .push_bind(request.cursor.trim().to_owned());
        }
        query.push(" ORDER BY ticker LIMIT ").push_bind(limit + 1);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let has_next = rows.len() > limit as usize;
        let rows = rows.into_iter().take(limit as usize).collect::<Vec<_>>();
        let next_cursor = if has_next {
            rows.last()
                .map(|row| row.get::<String, _>("ticker"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(Response::new(ListContractsResponse {
            contracts: rows.iter().map(contract_from_row).collect(),
            next_cursor,
        }))
    }

    async fn list_series(
        &self,
        request: Request<ListSeriesRequest>,
    ) -> Result<Response<ListSeriesResponse>, Status> {
        let request = request.into_inner();
        let limit = request.limit.clamp(1, 200) as i64;
        let mut query =
            QueryBuilder::new("SELECT series_ticker, title, description FROM refdata.series");
        if !request.cursor.trim().is_empty() {
            query
                .push(" WHERE series_ticker > ")
                .push_bind(request.cursor.trim().to_owned());
        }
        query
            .push(" ORDER BY series_ticker LIMIT ")
            .push_bind(limit + 1);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let has_next = rows.len() > limit as usize;
        let rows = rows.into_iter().take(limit as usize).collect::<Vec<_>>();
        let next_cursor = if has_next {
            rows.last()
                .map(|row| row.get::<String, _>("series_ticker"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(Response::new(ListSeriesResponse {
            series: rows.iter().map(series_from_row).collect(),
            next_cursor,
        }))
    }

    async fn list_events(
        &self,
        request: Request<ListEventsRequest>,
    ) -> Result<Response<ListEventsResponse>, Status> {
        let request = request.into_inner();
        let limit = request.limit.clamp(1, 200) as i64;
        let mut query = QueryBuilder::new(
            "SELECT event_ticker, series_ticker, title, description, expected_resolution_at, margin_model, outcome_kind, trading_halted, outcome_divider, outcome_step, outcome_anchor, outcome_min, outcome_max FROM refdata.events",
        );
        let mut has_where = false;
        if !request.series_ticker.trim().is_empty() {
            query
                .push(" WHERE series_ticker = ")
                .push_bind(request.series_ticker.trim().to_owned());
            has_where = true;
        }
        if let Some(value) = request
            .expected_resolution_from
            .as_ref()
            .and_then(timestamp_to_datetime)
        {
            query.push(if has_where { " AND " } else { " WHERE " });
            query.push("expected_resolution_at >= ").push_bind(value);
            has_where = true;
        }
        if let Some(value) = request
            .expected_resolution_to
            .as_ref()
            .and_then(timestamp_to_datetime)
        {
            query.push(if has_where { " AND " } else { " WHERE " });
            query.push("expected_resolution_at <= ").push_bind(value);
            has_where = true;
        }
        if !request.cursor.trim().is_empty() {
            query.push(if has_where { " AND " } else { " WHERE " });
            query
                .push("event_ticker > ")
                .push_bind(request.cursor.trim().to_owned());
        }
        query
            .push(" ORDER BY event_ticker LIMIT ")
            .push_bind(limit + 1);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let has_next = rows.len() > limit as usize;
        let rows = rows.into_iter().take(limit as usize).collect::<Vec<_>>();
        let next_cursor = if has_next {
            rows.last()
                .map(|row| row.get::<String, _>("event_ticker"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(Response::new(ListEventsResponse {
            events: rows.iter().map(event_from_row).collect(),
            next_cursor,
        }))
    }

    async fn transition_state(
        &self,
        request: Request<TransitionStateRequest>,
    ) -> Result<Response<()>, Status> {
        let request = request.into_inner();
        let new_state = contract_state_name(request.new_state)
            .ok_or_else(|| Status::invalid_argument("invalid contract state"))?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let old =
            sqlx::query("SELECT state::text FROM refdata.contracts WHERE ticker = $1 FOR UPDATE")
                .bind(&request.ticker)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?;
        let old = old
            .map(|row| row.get::<String, _>(0))
            .ok_or_else(|| Status::not_found("contract not found"))?;
        if new_state == "OPEN" {
            check_portfolio_listing(&mut tx, &request.ticker).await?;
        }
        sqlx::query("UPDATE refdata.contracts SET state = $1::refdata.contract_state, updated_at = now() WHERE ticker = $2")
            .bind(new_state).bind(&request.ticker).execute(&mut *tx).await.map_err(internal)?;
        sqlx::query("INSERT INTO refdata.contract_state_history (ticker, old_state, new_state, reason, changed_by) VALUES ($1, $2::refdata.contract_state, $3::refdata.contract_state, $4, 'refdata-svc')")
            .bind(&request.ticker).bind(old).bind(new_state).bind(request.reason).execute(&mut *tx).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        if new_state == "CLOSED" {
            // Best effort: the reconciler retries until the sequence is recorded.
            if let Err(error) = record_close_seq(&self.pool, &self.me, &request.ticker).await {
                tracing::warn!(ticker = %request.ticker, error = %error, "close sequence not recorded yet; reconciler will retry");
            }
        }
        Ok(Response::new(()))
    }

    async fn upsert_contract(
        &self,
        _request: Request<UpsertContractRequest>,
    ) -> Result<Response<Contract>, Status> {
        Err(Status::unimplemented(
            "contract upsert is not enabled in Phase 01",
        ))
    }

    async fn get_event(
        &self,
        request: Request<GetEventRequest>,
    ) -> Result<Response<Event>, Status> {
        let row = sqlx::query("SELECT event_ticker, series_ticker, title, description, expected_resolution_at, margin_model, outcome_kind, trading_halted, outcome_divider, outcome_step, outcome_anchor, outcome_min, outcome_max FROM refdata.events WHERE event_ticker = $1")
            .bind(request.into_inner().event_ticker).fetch_optional(&self.pool).await.map_err(internal)?
            .ok_or_else(|| Status::not_found("event not found"))?;
        Ok(Response::new(event_from_row(&row)))
    }
}

const CONTRACT_SELECT_BASE: &str = "SELECT ticker, event_ticker, series_ticker, kind::text AS kind, question, underlying, tick_size, min_price_ticks, max_price_ticks, lower_bound_ticks, upper_bound_ticks, multiplier_micro_usdc, max_order_size, position_limit_per_user, state::text AS state, listed_at, open_at, close_at, expected_resolution_at, settlement_source, oracle_policy, settlement_rule, close_global_seq, divider, multiplier_micro_per_display_unit, tick_value_micro, payoff_rule, payout_ticks FROM refdata.contracts";
const CONTRACT_SELECT: &str = "SELECT ticker, event_ticker, series_ticker, kind::text AS kind, question, underlying, tick_size, min_price_ticks, max_price_ticks, lower_bound_ticks, upper_bound_ticks, multiplier_micro_usdc, max_order_size, position_limit_per_user, state::text AS state, listed_at, open_at, close_at, expected_resolution_at, settlement_source, oracle_policy, settlement_rule, close_global_seq, divider, multiplier_micro_per_display_unit, tick_value_micro, payoff_rule, payout_ticks FROM refdata.contracts WHERE ticker = $1";

fn contract_from_row(row: &sqlx::postgres::PgRow) -> Contract {
    Contract {
        ticker: row.get("ticker"),
        event_ticker: row.get("event_ticker"),
        series_ticker: row.get("series_ticker"),
        kind: match row.get::<String, _>("kind").as_str() {
            "SCALAR" => 2,
            _ => 1,
        },
        question: row.get::<Option<String>, _>("question").unwrap_or_default(),
        underlying: row
            .get::<Option<String>, _>("underlying")
            .unwrap_or_default(),
        tick_size: row.get("tick_size"),
        min_price_ticks: row.get("min_price_ticks"),
        max_price_ticks: row.get("max_price_ticks"),
        lower_bound_ticks: row
            .get::<Option<i64>, _>("lower_bound_ticks")
            .unwrap_or_default(),
        upper_bound_ticks: row
            .get::<Option<i64>, _>("upper_bound_ticks")
            .unwrap_or_default(),
        multiplier_micro_usdc: row
            .get::<Option<i64>, _>("multiplier_micro_usdc")
            .unwrap_or_default(),
        max_order_size: row.get("max_order_size"),
        position_limit_per_user: row.get("position_limit_per_user"),
        state: contract_state_value(&row.get::<String, _>("state")),
        listed_at: optional_timestamp(row.get("listed_at")),
        open_at: optional_timestamp(row.get("open_at")),
        close_at: optional_timestamp(row.get("close_at")),
        expected_resolution_at: timestamp(row.get("expected_resolution_at")),
        settlement_source: row
            .get::<Option<String>, _>("settlement_source")
            .unwrap_or_default(),
        oracle_policy: row
            .get::<Option<String>, _>("oracle_policy")
            .unwrap_or_default(),
        settlement_rule: json_to_struct(row.get::<serde_json::Value, _>("settlement_rule")),
        close_global_seq: row
            .get::<Option<i64>, _>("close_global_seq")
            .unwrap_or_default() as u64,
        divider: row.get::<i64, _>("divider"),
        multiplier_micro_per_display_unit: row
            .get::<Option<i64>, _>("multiplier_micro_per_display_unit")
            .unwrap_or_default(),
        tick_value_micro: row.get::<i64, _>("tick_value_micro"),
        payoff_rule: row
            .get::<Option<serde_json::Value>, _>("payoff_rule")
            .and_then(json_to_struct),
        payout_ticks: row.get::<i64, _>("payout_ticks"),
    }
}

fn contract_state_name(value: i32) -> Option<&'static str> {
    match value {
        1 => Some("DRAFT"),
        2 => Some("LISTED"),
        3 => Some("OPEN"),
        4 => Some("CLOSED"),
        5 => Some("RESOLVING"),
        6 => Some("SETTLED"),
        7 => Some("CANCELLED"),
        8 => Some("HALTED"),
        _ => None,
    }
}

fn contract_state_value(value: &str) -> i32 {
    match value {
        "DRAFT" => 1,
        "LISTED" => 2,
        "OPEN" => 3,
        "CLOSED" => 4,
        "RESOLVING" => 5,
        "SETTLED" => 6,
        "CANCELLED" => 7,
        "HALTED" => 8,
        _ => 0,
    }
}

fn contract_kind_name(value: i32) -> Option<&'static str> {
    match value {
        1 => Some("BINARY"),
        2 => Some("SCALAR"),
        _ => None,
    }
}

fn timestamp_to_datetime(value: &Timestamp) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(value.seconds, value.nanos as u32)
}

fn series_from_row(row: &sqlx::postgres::PgRow) -> Series {
    Series {
        series_ticker: row.get("series_ticker"),
        title: row.get("title"),
        description: row.get("description"),
    }
}

fn event_from_row(row: &sqlx::postgres::PgRow) -> Event {
    Event {
        event_ticker: row.get("event_ticker"),
        series_ticker: row.get("series_ticker"),
        title: row.get("title"),
        description: row.get("description"),
        expected_resolution_at: timestamp(row.get("expected_resolution_at")),
        margin_model: row.get("margin_model"),
        outcome_kind: row.get("outcome_kind"),
        trading_halted: row.get("trading_halted"),
        outcome_divider: row
            .get::<Option<i64>, _>("outcome_divider")
            .unwrap_or_default(),
        outcome_step: row.get("outcome_step"),
        outcome_anchor: row.get("outcome_anchor"),
        outcome_min: row.get("outcome_min"),
        outcome_max: row.get("outcome_max"),
    }
}

/// CM-06: a contract on a PORTFOLIO event may only open when the whole event
/// passes the listing rules (one outcome axis, same ticks, same source,
/// resolution time and rounding, machine-readable payoffs). Runs inside the
/// transition's transaction so the check and the state change see one snapshot.
async fn check_portfolio_listing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ticker: &str,
) -> Result<(), Status> {
    use sarvex_domain::margin::listing::{
        validate_portfolio_event, ListingContract, ListingEvent, ListingKind,
    };
    use sarvex_domain::margin::{OutcomeGrid, OutcomeKind};

    let event = sqlx::query("SELECT e.event_ticker, e.margin_model, e.outcome_kind, e.outcome_divider, e.outcome_step, e.outcome_anchor, e.outcome_min, e.outcome_max FROM refdata.events e JOIN refdata.contracts c ON c.event_ticker = e.event_ticker WHERE c.ticker = $1 FOR SHARE OF e")
        .bind(ticker)
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
    if event.get::<String, _>("margin_model") != "PORTFOLIO" {
        return Ok(());
    }
    let event_ticker: String = event.get("event_ticker");
    let outcome_kind = match event.get::<String, _>("outcome_kind").as_str() {
        "CATEGORICAL" => OutcomeKind::Categorical,
        _ => OutcomeKind::Numeric,
    };
    let listing_event = ListingEvent {
        event_ticker: event_ticker.clone(),
        outcome_kind,
        outcome_divider: event.get("outcome_divider"),
        grid: OutcomeGrid {
            step: event.get("outcome_step"),
            anchor: event.get("outcome_anchor"),
            min: event.get("outcome_min"),
            max: event.get("outcome_max"),
        },
    };
    let contracts = sqlx::query("SELECT ticker, kind::text AS kind, divider, lower_bound_ticks, upper_bound_ticks, tick_value_micro, min_price_ticks, max_price_ticks, payout_ticks, payoff_rule, COALESCE(settlement_source, '') AS settlement_source, expected_resolution_at, settlement_rule FROM refdata.contracts WHERE event_ticker = $1 ORDER BY ticker")
        .bind(&event_ticker)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?
        .iter()
        .map(|row| ListingContract {
            ticker: row.get("ticker"),
            kind: if row.get::<String, _>("kind") == "SCALAR" {
                ListingKind::Future
            } else {
                ListingKind::Binary
            },
            divider: row.get("divider"),
            lower_bound_ticks: row.get("lower_bound_ticks"),
            upper_bound_ticks: row.get("upper_bound_ticks"),
            tick_value_micro: row.get("tick_value_micro"),
            min_price_ticks: row.get("min_price_ticks"),
            max_price_ticks: row.get("max_price_ticks"),
            payout_ticks: row.get("payout_ticks"),
            payoff_rule: row.get("payoff_rule"),
            settlement_source: row.get("settlement_source"),
            expected_resolution_at: row
                .get::<DateTime<Utc>, _>("expected_resolution_at")
                .to_rfc3339(),
            settlement_rule: row.get("settlement_rule"),
        })
        .collect::<Vec<_>>();
    validate_portfolio_event(&listing_event, &contracts).map_err(|violations| {
        let detail = violations
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        Status::failed_precondition(format!(
            "LISTING_INVALID: {event_ticker} cannot open under PORTFOLIO margin: {detail}"
        ))
    })
}

fn timestamp(value: DateTime<Utc>) -> Option<Timestamp> {
    Some(Timestamp {
        seconds: value.timestamp(),
        nanos: value.timestamp_subsec_nanos() as i32,
    })
}

fn optional_timestamp(value: Option<DateTime<Utc>>) -> Option<Timestamp> {
    value.map(|v| Timestamp {
        seconds: v.timestamp(),
        nanos: v.timestamp_subsec_nanos() as i32,
    })
}

fn json_to_struct(value: JsonValue) -> Option<Struct> {
    match value {
        JsonValue::Object(map) => Some(Struct {
            fields: map
                .into_iter()
                .map(|(key, value)| (key, json_to_value(value)))
                .collect(),
        }),
        _ => None,
    }
}

fn json_to_value(value: JsonValue) -> Value {
    let kind = match value {
        JsonValue::Null => Kind::NullValue(0),
        JsonValue::Bool(value) => Kind::BoolValue(value),
        JsonValue::Number(value) => Kind::NumberValue(value.as_f64().unwrap_or_default()),
        JsonValue::String(value) => Kind::StringValue(value),
        JsonValue::Array(values) => Kind::ListValue(ListValue {
            values: values.into_iter().map(json_to_value).collect(),
        }),
        JsonValue::Object(values) => Kind::StructValue(Struct {
            fields: values
                .into_iter()
                .map(|(key, value)| (key, json_to_value(value)))
                .collect(),
        }),
    };
    Value { kind: Some(kind) }
}

fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env::var("RUST_LOG").unwrap_or_else(|_| "info".to_owned()))
        .with_target(false)
        .try_init();
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod close_tests {
    use super::*;

    fn not_found(message: &str) -> MeCoreError {
        MeCoreError::Status(Box::new(tonic::Status::not_found(message)))
    }

    #[test]
    fn classifies_engine_answers() {
        assert_eq!(
            classify_close_error(&not_found("BOOK_ALREADY_CLOSED")),
            Some(CloseOutcome::AlreadyClosed)
        );
        assert_eq!(
            classify_close_error(&not_found("BOOK_NOT_FOUND")),
            Some(CloseOutcome::NoBook)
        );
        assert_eq!(classify_close_error(&not_found("OTHER")), None);
        assert_eq!(classify_close_error(&MeCoreError::OutcomeUnknown), None);
    }
}
