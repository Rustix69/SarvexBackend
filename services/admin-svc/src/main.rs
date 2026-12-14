use admin_svc::{auth, config::Config, router, AppState};
use std::{env, net::SocketAddr};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    sarvex_runtime::init_tracing("admin-svc");
    let cfg = Config::from_env()?;
    let pool = sarvex_db::connect().await?;
    auth::bootstrap(&pool, &cfg).await?;
    let port = env::var("HTTP_PORT").unwrap_or_else(|_| "8090".to_owned());
    admin_svc::snapshots::spawn(pool.clone());
    admin_svc::comms::spawn_job(pool.clone());
    let state = AppState::new(pool, cfg)?;
    admin_svc::comms::spawn_listener(state.pool.clone(), state.comms_live.clone());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}")).await?;
    tracing::info!(%port, "admin-svc listening");
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}
