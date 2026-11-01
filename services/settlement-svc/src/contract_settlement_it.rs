//! End-to-end test of `SettleContract` on a contract that traded: fills, positions, a finalized oracle resolution and a
//! funded house escrow, against a real Postgres and running ledger-svc, refdata-svc, oracle-svc and position-svc.
//! Ignored by default. It guards the three defects found in SCALABILITY_REVIEW section 5:
//!   1. the caught-up check reads the stream name position-svc actually writes (`exec.fills.*`);
//!   2. positions whose last fill precedes `close_global_seq` are not filtered out;
//!   3. more than 500 holders are all paid (cursor paging), nothing is swept as "rounding".
//!
//! ```text
//! DATABASE_URL=postgres://... LEDGER_ADDR=http://127.0.0.1:50052 REFDATA_ADDR=http://127.0.0.1:50051 \
//!   ORACLE_ADDR=http://127.0.0.1:50057 POSITION_ADDR=http://127.0.0.1:50056 \
//!   cargo test -p settlement-svc contract_settlement_it -- --ignored --nocapture --test-threads=1
//! ```

use crate::SettlementService;
use sarvex_contracts::sarvex::v1::{
    ledger_client::LedgerClient, oracle_client::OracleClient, position_client::PositionClient,
    ref_data_client::RefDataClient, settlement_server::Settlement, AdminCreditDepositRequest,
    LedgerEntry, PostTransactionRequest, SettleContractRequest,
};
use sqlx::{postgres::PgPoolOptions, PgPool};
use tonic::{transport::Endpoint, Request};

const USDC: i64 = 1_000_000;
const HOLDERS_PER_SIDE: i64 = 300; // 600 holders in total: more than one 500-row page

fn channel(var: &str, default: &str) -> tonic::transport::Channel {
    Endpoint::from_shared(std::env::var(var).unwrap_or_else(|_| default.into()))
        .unwrap()
        .connect_lazy()
}

async fn balance(pool: &PgPool, code: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE((SELECT e.running_balance_micro_usdc FROM ledger.entries e JOIN ledger.accounts a ON a.account_id=e.account_id WHERE a.account_code=$1 ORDER BY e.entry_id DESC LIMIT 1),0)::BIGINT")
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore]
async fn contract_with_fills_settles_every_holder_and_balances_to_zero() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let pool = PgPoolOptions::new().max_connections(10).connect(&url).await.unwrap();
    let ledger = LedgerClient::new(channel("LEDGER_ADDR", "http://127.0.0.1:50052"));
    let service = SettlementService {
        pool: pool.clone(),
        refdata: RefDataClient::new(channel("REFDATA_ADDR", "http://127.0.0.1:50051")),
        oracle: OracleClient::new(channel("ORACLE_ADDR", "http://127.0.0.1:50057")),
        positions: PositionClient::new(channel("POSITION_ADDR", "http://127.0.0.1:50056")),
        ledger: ledger.clone(),
        publisher: None,
        portfolio_enabled: false,
    };

    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let event = format!("XEV-SC{run}");
    let ticker = format!("SX-SC{run}-B450");
    let base = run * 1000; // fill / close sequences unique to this run
    let (fill_seq, close_seq) = (base + 10, base + 100);

    // Catalog: a CLOSED binary that pays YES when the value is 451 or more; the oracle finalized 460, so YES wins.
    sqlx::query("INSERT INTO refdata.series (series_ticker, title) VALUES ('XS-SC','sc') ON CONFLICT DO NOTHING")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO refdata.events (event_ticker, series_ticker, title, expected_resolution_at) VALUES ($1,'XS-SC','sc','2026-10-14T12:30:00Z')")
        .bind(&event).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO refdata.contracts (ticker, event_ticker, series_ticker, kind, tick_size, min_price_ticks, max_price_ticks, lower_bound_ticks, upper_bound_ticks, tick_value_micro, divider, max_order_size, position_limit_per_user, state, expected_resolution_at, settlement_source, settlement_rule, payoff_rule, payout_ticks, close_global_seq) VALUES ($1,$2,'XS-SC','BINARY',1,1,99,1,99,0,100,100000,100000,'CLOSED','2026-10-14T12:30:00Z','BLS','{\"rounding_step\":1}','{\"type\":\"range\",\"lo\":451,\"hi\":null,\"outcome_divider\":100}',100,$3)")
        .bind(&ticker).bind(&event).bind(close_seq).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO oracle.resolutions (event_ticker, status, numeric_value, finalized_at) VALUES ($1,'FINALIZED',460,now())")
        .bind(&event).execute(&pool).await.unwrap();

    // One real fill below the close sequence, already posted, and the position consumer caught up to it.
    for (id, user) in [("a", "sc_maker"), ("b", "sc_taker")] {
        sqlx::query("INSERT INTO orders.orders (order_id, user_id, client_order_id, ticker, side, action, price_ticks, count, filled_count, tif, status) VALUES ($1,$2,$1,$3,1,1,50,1,1,1,'FILLED')")
            .bind(format!("sc{run}{id}")).bind(user).bind(&ticker).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO orders.fills (fill_id, ticker, global_seq, contract_seq, maker_order_id, taker_order_id, maker_user_id, taker_user_id, maker_side, maker_action, taker_side, taker_action, price_ticks, count, aggressor_side, posted) VALUES ($1,$2,$3,1,$4,$5,'sc_maker','sc_taker',1,1,2,1,50,1,2,TRUE)")
        .bind(format!("fill_{fill_seq}")).bind(&ticker).bind(fill_seq).bind(format!("sc{run}a")).bind(format!("sc{run}b")).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO position.consumer_offsets (consumer_name, stream_name, last_global_seq) VALUES ($1,'exec.fills.*',$2) ON CONFLICT (consumer_name) DO UPDATE SET last_global_seq = GREATEST(position.consumer_offsets.last_global_seq, $2)")
        .bind(format!("sc-it-{run}")).bind(fill_seq).execute(&pool).await.unwrap();

    // 300 long holders (+2 YES, win 2 USDC each) and 300 short holders (-2 YES, win nothing), all with last_global_seq < close.
    sqlx::query("INSERT INTO position.positions (user_id, ticker, net_qty, last_global_seq) SELECT 'sc' || $1::text || '_' || n, $2, CASE WHEN n % 2 = 0 THEN 2 ELSE -2 END, $3 FROM generate_series(1, $4) n")
        .bind(run).bind(&ticker).bind(fill_seq).bind(HOLDERS_PER_SIDE * 2).execute(&pool).await.unwrap();
    // Real users already have a cash account from their first deposit.
    sqlx::query("INSERT INTO ledger.accounts (account_code, account_type, currency, user_id) SELECT 'LIAB:USER:sc' || $1::text || '_' || n || ':CASH', 'LIABILITY'::ledger.account_type, 'USDC', 'sc' || $1::text || '_' || n FROM generate_series(1, $2) n ON CONFLICT (account_code) DO NOTHING")
        .bind(run).bind(HOLDERS_PER_SIDE * 2).execute(&pool).await.unwrap();
    let winners = HOLDERS_PER_SIDE;
    let expected_payout = winners * 2 * USDC;

    // The router creates the per-contract house account when the first fill posts; do the same here.
    sqlx::query("INSERT INTO ledger.accounts (account_code, account_type, currency) VALUES ($1, 'LIABILITY'::ledger.account_type, 'USDC') ON CONFLICT (account_code) DO NOTHING")
        .bind(format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}")).execute(&pool).await.unwrap();

    // Escrow in the house account = the payouts plus 3 USDC that is genuinely left over and must be swept.
    let escrow = expected_payout + 3 * USDC;
    ledger.clone().admin_credit_deposit(AdminCreditDepositRequest { user_id: format!("sc_funder{run}"), amount_micro_usdc: escrow, note: "sc".into() }).await.unwrap();
    ledger.clone().post_transaction(PostTransactionRequest {
        idempotency_key: format!("sc:escrow:{run}"),
        reason_code: "TEST_ESCROW".into(),
        entries: vec![
            LedgerEntry { account_code: format!("LIAB:USER:sc_funder{run}:CASH"), direction: "DR".into(), amount_micro_usdc: escrow, memo: String::new() },
            LedgerEntry { account_code: format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}"), direction: "CR".into(), amount_micro_usdc: escrow, memo: String::new() },
        ],
        metadata: None,
    }).await.unwrap();
    let rounding_before = balance(&pool, "REVENUE:SETTLEMENT_ROUNDING").await;

    let result = service
        .settle_contract(Request::new(SettleContractRequest { ticker: ticker.clone(), event_ticker: event.clone() }))
        .await
        .expect("SettleContract must succeed once fills are posted and the position consumer has caught up")
        .into_inner();

    assert_eq!(result.positions_settled as i64, HOLDERS_PER_SIDE * 2, "every holder is settled, not just the first page of 500");
    assert_eq!(result.total_payout_micro_usdc, expected_payout);
    for n in [2_i64, 300, 598, 600] {
        let cash = balance(&pool, &format!("LIAB:USER:sc{run}_{n}:CASH")).await;
        assert_eq!(cash, 2 * USDC, "winner {n} (beyond the first 500 by user id included) is paid 2 USDC");
    }
    for n in [1_i64, 599] {
        assert_eq!(balance(&pool, &format!("LIAB:USER:sc{run}_{n}:CASH")).await, 0, "losing short {n} gets nothing");
    }
    assert_eq!(balance(&pool, &format!("LIAB:HOUSE:UNSETTLED_TRADES:{ticker}")).await, 0, "the escrow account ends at zero");
    assert_eq!(
        balance(&pool, "REVENUE:SETTLEMENT_ROUNDING").await - rounding_before,
        3 * USDC,
        "only the genuine leftover is swept, not unpaid holders"
    );
    let state: String = sqlx::query_scalar("SELECT state::text FROM refdata.contracts WHERE ticker=$1").bind(&ticker).fetch_one(&pool).await.unwrap();
    assert_eq!(state, "SETTLED");

    // Replaying the call returns the stored result and posts nothing more.
    let replay = service
        .settle_contract(Request::new(SettleContractRequest { ticker: ticker.clone(), event_ticker: event.clone() }))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(replay.total_payout_micro_usdc, expected_payout);
    assert_eq!(balance(&pool, "REVENUE:SETTLEMENT_ROUNDING").await - rounding_before, 3 * USDC);
}
