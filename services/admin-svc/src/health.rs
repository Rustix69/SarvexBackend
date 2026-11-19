//! `GET /admin/v1/system/health` (plan step 14): which services answer, and whether the
//! background queues (outboxes) are keeping up. Read-only.

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{extract::State, Json};
use serde_json::{json, Value};
use sqlx::Row;
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// `(name, host, port)` of every service's HTTP port on the compose network.
const SERVICES: &[(&str, &str, u16)] = &[
    ("refdata-svc", "refdata-svc", 8080),
    ("ledger-svc", "ledger-svc", 8081),
    ("risk-svc", "risk-svc", 8082),
    ("me-core-adapter", "me-core-adapter", 8084),
    ("order-router", "order-router", 8085),
    ("position-svc", "position-svc", 8086),
    ("marketdata-svc", "marketdata-svc", 8087),
    ("oracle-svc", "oracle-svc", 8088),
    ("settlement-svc", "settlement-svc", 8089),
    ("rfq-svc", "rfq-svc", 8091),
    ("gw-rest", "gw-rest", 18080),
    ("gw-ws", "gw-ws", 8082),
];

/// One `GET /readyz` over a plain TCP connection: (answered 200, latency ms, detail).
async fn probe(host: &str, port: u16) -> (bool, u128, String) {
    let started = Instant::now();
    let attempt = async {
        let mut stream = TcpStream::connect((host, port)).await?;
        let request = format!("GET /readyz HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut buf = vec![0u8; 64];
        let n = stream.read(&mut buf).await?;
        Ok::<String, std::io::Error>(String::from_utf8_lossy(&buf[..n]).to_string())
    };
    match tokio::time::timeout(Duration::from_secs(2), attempt).await {
        Ok(Ok(head)) => {
            let status = head.split_whitespace().nth(1).unwrap_or("").to_string();
            (status == "200", started.elapsed().as_millis(), status)
        }
        Ok(Err(e)) => (false, started.elapsed().as_millis(), e.to_string()),
        Err(_) => (false, 2000, "timeout".to_string()),
    }
}

/// `{pending, failed, oldest_pending_age_s}` for one queue table, or an error note if the query fails.
async fn backlog(
    pool: &sqlx::PgPool,
    name: &str,
    table: &str,
    pending: &str,
    failed: &str,
    age_col: &str,
) -> Value {
    // Table and column names are constants from this file, never from the request.
    let sql = format!(
        "SELECT count(*) FILTER (WHERE {pending}) AS pending, count(*) FILTER (WHERE {failed}) AS failed, \
                EXTRACT(EPOCH FROM now() - min({age_col}) FILTER (WHERE {pending}))::float8 AS age \
         FROM {table}"
    );
    match sqlx::query(&sql).fetch_one(pool).await {
        Ok(r) => json!({
            "name": name,
            "pending": r.get::<i64, _>("pending"),
            "failed": r.get::<i64, _>("failed"),
            "oldest_pending_age_s": r.get::<Option<f64>, _>("age"),
        }),
        Err(e) => json!({"name": name, "error": e.to_string()}),
    }
}

/// A table that is only ever written. Counting its rows would scan millions of them on every
/// refresh, so report the planner's estimate and its size on disk instead.
async fn unread_table(pool: &sqlx::PgPool, name: &str, table: &str) -> Value {
    match sqlx::query(
        "SELECT reltuples::bigint AS rows, pg_total_relation_size(oid) AS bytes FROM pg_class WHERE oid = $1::regclass",
    )
    .bind(table)
    .fetch_one(pool)
    .await
    {
        Ok(r) => json!({
            "name": name,
            "pending": r.get::<i64, _>("rows").max(0),
            "failed": 0,
            "oldest_pending_age_s": null,
            "estimated": true,
            "size_bytes": r.get::<i64, _>("bytes"),
        }),
        Err(e) => json!({"name": name, "error": e.to_string()}),
    }
}

pub async fn health(
    State(state): State<AppState>,
    _operator: Operator,
) -> Result<Json<Value>, ApiError> {
    let pool = &state.pool;
    let probes = futures_probe().await;
    let backlogs = vec![
        backlog(
            pool,
            "Fill posting",
            "orders.fill_posting_outbox",
            "status = 'PENDING'",
            "status = 'FAILED'",
            "created_at",
        )
        .await,
        backlog(
            pool,
            "Execution events",
            "orders.execution_event_outbox",
            "status = 'PENDING'",
            "status = 'FAILED'",
            "created_at",
        )
        .await,
        unread_table(
            pool,
            "Ledger events (nothing reads this)",
            "ledger.ledger_event_outbox",
        )
        .await,
        backlog(
            pool,
            "Margin journal",
            "risk.margin_journal",
            "status = 'PENDING'",
            "status = 'REJECTED'",
            "created_at",
        )
        .await,
    ];

    // Position consumers: how far behind the newest fill each one is.
    let lag = sqlx::query(
        "SELECT consumer_name, last_global_seq, \
                (SELECT COALESCE(max(global_seq), 0) FROM orders.fills) - last_global_seq AS lag \
         FROM position.consumer_offsets ORDER BY consumer_name",
    )
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.iter()
            .map(|r| {
                json!({
                    "consumer": r.get::<String, _>("consumer_name"),
                    "lag": r.get::<i64, _>("lag"),
                })
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();

    let idempotency = sqlx::query(
        "SELECT count(*) AS total, count(*) FILTER (WHERE expires_at < now()) AS expired \
         FROM gateway.idempotency_records",
    )
    .fetch_one(pool)
    .await
    .map(|r| json!({"total": r.get::<i64, _>("total"), "expired": r.get::<i64, _>("expired")}))
    .unwrap_or(Value::Null);

    let services_ok = probes.iter().all(|p| p["ok"] == json!(true));
    Ok(Json(json!({
        "services": probes,
        "all_services_ok": services_ok,
        "backlogs": backlogs,
        "position_lag": lag,
        "idempotency": idempotency,
        "checked_at": chrono::Utc::now().to_rfc3339(),
    })))
}

/// Probes every service at once.
async fn futures_probe() -> Vec<Value> {
    let mut tasks = Vec::new();
    for (name, host, port) in SERVICES {
        let (name, host, port) = (*name, *host, *port);
        tasks.push(tokio::spawn(async move {
            let (ok, ms, detail) = probe(host, port).await;
            json!({"name": name, "ok": ok, "latency_ms": ms, "detail": detail})
        }));
    }
    let mut out = Vec::new();
    for t in tasks {
        if let Ok(v) = t.await {
            out.push(v);
        }
    }
    out
}
