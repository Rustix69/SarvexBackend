//! Admin API for exchange operators (sign-in, dashboard, audit log). Separate from the trader API.

pub mod analytics;
pub mod audit;
pub mod auth;
pub mod builder;
pub mod comms;
pub mod config;
pub mod contracts;
pub mod error;
pub mod health;
pub mod ledger;
pub mod orders;
pub mod overview;
pub mod search;
pub mod settlements;
pub mod snapshots;
pub mod totp;
pub mod twofactor;
pub mod users;

use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderName, HeaderValue, Method, StatusCode},
    middleware,
    response::IntoResponse,
    routing::{get, patch, post},
    Json, Router,
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use tower_http::{cors::CorsLayer, set_header::SetResponseHeaderLayer};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: Arc<config::Config>,
    /// A valid hash checked when the username is unknown, so timing does not reveal which names exist.
    pub dummy_hash: Arc<String>,
    pub login_limiter: Arc<auth::LoginLimiter>,
    /// Live announcement and vote events for the admin panel (`GET /admin/v1/comms/live`).
    pub comms_live: tokio::sync::broadcast::Sender<serde_json::Value>,
}

impl AppState {
    pub fn new(pool: PgPool, cfg: config::Config) -> anyhow::Result<Self> {
        let dummy_hash = sarvex_auth::hash_password("not-a-real-password-just-for-timing")?;
        let limiter = auth::LoginLimiter::new(cfg.login_per_minute);
        Ok(Self {
            pool,
            cfg: Arc::new(cfg),
            dummy_hash: Arc::new(dummy_hash),
            login_limiter: Arc::new(limiter),
            comms_live: tokio::sync::broadcast::channel(1024).0,
        })
    }
}

pub fn router(state: AppState) -> Router {
    let origins: Vec<HeaderValue> = state
        .cfg
        .cors_origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect();
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::OPTIONS])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
    let api = Router::new()
        .route("/admin/v1/auth/login", post(auth::login))
        .route("/admin/v1/auth/login/mfa", post(twofactor::login_mfa))
        .route("/admin/v1/auth/totp/setup", post(twofactor::setup))
        .route("/admin/v1/auth/totp/enable", post(twofactor::enable))
        .route("/admin/v1/auth/totp/disable", post(twofactor::disable))
        .route("/admin/v1/auth/me", get(auth::me))
        .route("/admin/v1/auth/password", post(auth::change_password))
        .route("/admin/v1/overview", get(overview::overview))
        .route("/admin/v1/audit", get(audit::list))
        .route("/admin/v1/search", get(search::search))
        .route("/admin/v1/activity", get(analytics::activity))
        .route("/admin/v1/analytics/daily", get(analytics::daily))
        .route(
            "/admin/v1/analytics/top-markets",
            get(analytics::top_markets),
        )
        .route("/admin/v1/analytics/top-users", get(analytics::top_users))
        .route("/admin/v1/analytics/breakdown", get(analytics::breakdown))
        .route("/admin/v1/analytics/heatmap", get(analytics::heatmap))
        .route("/admin/v1/analytics/bot-share", get(analytics::bot_share))
        .route("/admin/v1/analytics/orders", get(analytics::order_stats))
        .route("/admin/v1/orders", get(orders::orders))
        .route("/admin/v1/orders/{order_id}", get(orders::order_detail))
        .route("/admin/v1/fills", get(orders::fills))
        .route("/admin/v1/trigger-orders", get(orders::triggers))
        .route("/admin/v1/settlements", get(settlements::settlements))
        .route(
            "/admin/v1/settlements/{ticker}",
            get(settlements::settlement_detail),
        )
        .route(
            "/admin/v1/event-settlements",
            get(settlements::event_settlements),
        )
        .route(
            "/admin/v1/event-settlements/{event_ticker}",
            get(settlements::event_settlement_detail),
        )
        .route("/admin/v1/resolutions", get(settlements::resolutions))
        .route("/admin/v1/ledger/accounts", get(ledger::accounts))
        .route(
            "/admin/v1/ledger/accounts/{account_id}/entries",
            get(ledger::account_entries),
        )
        .route("/admin/v1/ledger/transactions", get(ledger::transactions))
        .route(
            "/admin/v1/ledger/transactions/{tx_id}",
            get(ledger::transaction_detail),
        )
        .route("/admin/v1/ledger/holds", get(ledger::holds))
        .route("/admin/v1/contracts", get(contracts::list).post(builder::create))
        .route("/admin/v1/contracts/validate", post(builder::validate))
        .route("/admin/v1/listing/options", get(builder::options))
        .route("/admin/v1/series/{ticker}/last-event", get(builder::last_event))
        .route(
            "/admin/v1/announcements",
            get(comms::list_announcements).post(comms::create_announcement),
        )
        .route("/admin/v1/announcements/{id}", patch(comms::update_announcement))
        .route("/admin/v1/announcements/{id}/publish", post(comms::publish_announcement))
        .route("/admin/v1/announcements/{id}/withdraw", post(comms::withdraw_announcement))
        .route("/admin/v1/comms/live", get(comms::live))
        .route("/admin/v1/requests", get(comms::list_requests))
        .route("/admin/v1/requests/{id}/review", post(comms::review_request))
        .route("/admin/v1/requests/{id}/decline", post(comms::decline_request))
        .route("/admin/v1/requests/{id}/merge", post(comms::merge_request))
        .route("/admin/v1/config", get(comms::config))
        .route("/admin/v1/polls", get(comms::list_polls).post(comms::create_poll))
        .route("/admin/v1/polls/{id}/close", post(comms::close_poll))
        .route("/admin/v1/polls/{id}/outcome", post(comms::record_outcome))
        .route("/admin/v1/polls/{id}/results", get(comms::poll_results))
        .route("/admin/v1/contracts/{ticker}", get(contracts::detail))
        .route("/admin/v1/users", get(users::list))
        .route("/admin/v1/users/{user_id}", get(users::profile))
        .route("/admin/v1/system/health", get(health::health))
        // Everything under /admin/v1 sits behind the optional IP allow-list; health checks do not.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            twofactor::ip_guard,
        ));
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(api)
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(cors)
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    Json(json!({"status": "ok", "service": "admin-svc"}))
}

async fn readyz(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (StatusCode::OK, Json(json!({"status": "ready"}))),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "not_ready"})),
        ),
    }
}
