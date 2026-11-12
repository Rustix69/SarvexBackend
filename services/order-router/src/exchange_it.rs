//! Exchange mode enforced by a running order-router (the authority), over gRPC.
//! Ignored by default:
//!
//! ```text
//! DATABASE_URL=... ROUTER_ADDR=http://127.0.0.1:50053 \
//!   cargo test -p order-router exchange_it -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The test changes `orders.exchange_status` and puts it back to OPEN at the end.

use sarvex_contracts::sarvex::v1::{order_router_client::OrderRouterClient, CancelOrderRequest, SubmitOrderRequest};
use sqlx::postgres::PgPoolOptions;
use tonic::transport::Endpoint;

async fn set(pool: &sqlx::PgPool, sql: &str) {
    sqlx::query(sql).execute(pool).await.unwrap();
    // The router reloads the mode every second.
    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
}

fn order(n: u32) -> SubmitOrderRequest {
    SubmitOrderRequest {
        user_id: "exchange_it_user".into(),
        client_order_id: format!("exchange-it-{n}-{}", std::process::id()),
        ticker: "SX-NOT-A-REAL-TICKER".into(),
        side: 1,
        action: 1,
        price_ticks: 51,
        count: 1,
        tif: 1,
        idempotency_key: format!("exchange-it-{n}-{}", std::process::id()),
        ..Default::default()
    }
}

fn cancel() -> CancelOrderRequest {
    CancelOrderRequest { user_id: "exchange_it_user".into(), order_id: "ord_does_not_exist".into(), client_order_id: String::new() }
}

#[tokio::test]
#[ignore]
async fn router_enforces_the_exchange_mode() {
    let pool = PgPoolOptions::new().max_connections(2).connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let mut router = OrderRouterClient::new(Endpoint::from_shared(std::env::var("ROUTER_ADDR").unwrap()).unwrap().connect_lazy());
    let blocked = |status: &tonic::Status, code: &str| status.code() == tonic::Code::Unavailable && status.message().starts_with(&format!("{code}: "));

    // CANCEL_ONLY: new orders refused with the code, cancels get past the gate.
    set(&pool, "UPDATE orders.exchange_status SET mode='CANCEL_ONLY', message='exchange_it', maintenance_starts_at=NULL, maintenance_ends_at=NULL WHERE id").await;
    let refused = router.submit_order(order(1)).await.unwrap_err();
    assert!(blocked(&refused, "EXCHANGE_CANCEL_ONLY"), "{refused:?}");
    assert!(refused.message().contains("exchange_it"), "the operator's message reaches the caller");
    let cancel_result = router.cancel_order(cancel()).await;
    assert!(!matches!(&cancel_result, Err(status) if status.message().starts_with("EXCHANGE_")), "cancels are allowed in cancel-only: {cancel_result:?}");

    // CLOSED: cancels are refused too.
    set(&pool, "UPDATE orders.exchange_status SET mode='CLOSED' WHERE id").await;
    assert!(blocked(&router.submit_order(order(2)).await.unwrap_err(), "EXCHANGE_CLOSED"));
    assert!(blocked(&router.cancel_order(cancel()).await.unwrap_err(), "EXCHANGE_CLOSED"));

    // A maintenance window overrides an OPEN configuration while it lasts...
    set(&pool, "UPDATE orders.exchange_status SET mode='OPEN', maintenance_mode='CANCEL_ONLY', maintenance_starts_at=now() - interval '1 minute', maintenance_ends_at=now() + interval '1 hour' WHERE id").await;
    assert!(blocked(&router.submit_order(order(3)).await.unwrap_err(), "EXCHANGE_CANCEL_ONLY"), "inside the window");
    // ...and stops applying by itself once it is over.
    set(&pool, "UPDATE orders.exchange_status SET maintenance_starts_at=now() - interval '2 hours', maintenance_ends_at=now() - interval '1 hour' WHERE id").await;
    let after = router.submit_order(order(4)).await;
    assert!(!matches!(&after, Err(status) if status.message().starts_with("EXCHANGE_")), "the window has ended: {after:?}");

    // OPEN: the gate is passed (the order then fails further on, for an unrelated reason).
    set(&pool, "UPDATE orders.exchange_status SET mode='OPEN', message='', maintenance_starts_at=NULL, maintenance_ends_at=NULL WHERE id").await;
    let open = router.submit_order(order(5)).await;
    assert!(!matches!(&open, Err(status) if status.message().starts_with("EXCHANGE_")), "{open:?}");
    println!("ok: cancel-only, closed, maintenance window and open all enforced by the router");
}
