//! Integration test against a running me-core (`ME_CORE_ADDR`, default http://127.0.0.1:50054).
//! Run: `cargo test -p sarvex-me-client --test ioc_engine_it -- --ignored --nocapture`
//! Guards the fix where an unmatched IOC order used to rest in the book (hold already released, later fills unpostable).
use sarvex_contracts::sarvex::v1::{AddBookRequest, ContractKind, MeCancelOrderRequest, MeSubmitOrderRequest, Side};
use sarvex_me_client::{MeCoreClient, FLAG_IOC};
use std::time::Duration;

fn submit(order_id: &str, user: &str, ticker: &str, action: i32, price: i64, count: i64, flags: u32) -> MeSubmitOrderRequest {
    MeSubmitOrderRequest {
        order_id: order_id.to_owned(),
        user_id: user.to_owned(),
        hold_id: String::new(),
        ticker: ticker.to_owned(),
        side: Side::Yes as i32,
        action,
        price_ticks: price,
        count,
        flags,
        stp: 0,
    }
}

#[tokio::test]
#[ignore]
async fn unmatched_ioc_does_not_rest_and_gtc_still_does() {
    let addr = std::env::var("ME_CORE_ADDR").unwrap_or_else(|_| "http://127.0.0.1:50054".to_owned());
    let me = MeCoreClient::connect_lazy(addr, Duration::from_secs(5)).expect("client");
    let ticker = format!("IOC-TEST-{}", std::process::id());
    me.add_book(AddBookRequest { ticker: ticker.clone(), kind: ContractKind::Binary as i32, tick_size: 1, min_price_ticks: 1, max_price_ticks: 99 })
        .await
        .expect("add_book");
    let buy = sarvex_contracts::sarvex::v1::Action::Buy as i32;
    let sell = sarvex_contracts::sarvex::v1::Action::Sell as i32;

    // 1. An IOC buy with nothing to match is accepted, fills nothing and must NOT rest.
    let ioc = me.submit_order(submit("ord-ioc-1", "alice", &ticker, buy, 40, 5, FLAG_IOC)).await.expect("submit ioc");
    assert!(ioc.accepted, "IOC order should be accepted: {:?}", ioc.reject_code);
    assert!(ioc.fills.is_empty());
    let book = me.get_book_snapshot(ticker.clone(), 10).await.expect("snapshot");
    assert!(book.bids.is_empty(), "an unmatched IOC order rested in the book: {:?}", book.bids);

    // 2. A later sell at the same price therefore finds no counterparty.
    let sell_ioc = me.submit_order(submit("ord-ioc-2", "bob", &ticker, sell, 40, 5, FLAG_IOC)).await.expect("submit sell ioc");
    assert!(sell_ioc.fills.is_empty(), "IOC sell must not fill against a cancelled IOC buy");

    // 3. A GTC order still rests and an IOC order still trades against it.
    let gtc = me.submit_order(submit("ord-gtc-1", "carol", &ticker, buy, 41, 3, 0)).await.expect("submit gtc");
    assert!(gtc.accepted);
    let book = me.get_book_snapshot(ticker.clone(), 10).await.expect("snapshot");
    assert_eq!(book.bids.len(), 1, "GTC order should rest");
    let hit = me.submit_order(submit("ord-ioc-3", "dave", &ticker, sell, 41, 2, FLAG_IOC)).await.expect("submit hit");
    assert_eq!(hit.fills.len(), 1, "IOC sell should fill against the resting GTC buy");
    assert_eq!(hit.fills[0].count, 2);
    let _ = me.cancel_order(MeCancelOrderRequest { order_id: "ord-gtc-1".to_owned() }).await;
}
