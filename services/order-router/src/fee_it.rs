//! Fee path against a real ledger-svc and Postgres: the reserve in the order hold, the fee
//! committed from that hold, the cash fallback for closing fills, the journal row for a zero
//! fee, release of the unused reserve, and a retry that must not charge twice.
//!
//! Ignored by default (it needs the ledger and a database with migrations applied):
//!
//! ```text
//! DATABASE_URL=postgres://sarvex@127.0.0.1:5432/sarvex LEDGER_ADDR=http://127.0.0.1:50052 TAKER_FEE_BPS=50 \
//!   cargo test -p order-router fee_it -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The expectations are computed from the fee schedule in force, so the same test passes at
//! 0 bps (nothing posted, zero rows journalled) and at any other rate.

use crate::{fill_hold_amount, incentives, order_fee_reserve, posting, release_order_remainder, FILL_POSTING_SELECT};
use sarvex_contracts::sarvex::v1::{
    ledger_client::LedgerClient, ref_data_client::RefDataClient, Action, AdminCreditDepositRequest, Contract, ContractKind,
    PlaceHoldRequest, Side,
};
use sarvex_domain::fees::{binary_leg_basis_micro, FeeSchedule, FEE_REVENUE_ACCOUNT, MAKER_INCENTIVE_EXPENSE_ACCOUNT};
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use tonic::transport::{Channel, Endpoint};

const USDC: i64 = 1_000_000;

async fn balance(pool: &PgPool, code: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE((SELECT e.running_balance_micro_usdc FROM ledger.entries e JOIN ledger.accounts a ON a.account_id=e.account_id WHERE a.account_code=$1 ORDER BY e.entry_id DESC LIMIT 1), 0)::BIGINT")
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn cash(pool: &PgPool, user: &str) -> i64 {
    balance(pool, &format!("LIAB:USER:{user}:CASH")).await
}

async fn hold_remaining(pool: &PgPool, hold_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE((SELECT amount_micro_usdc - committed_micro_usdc - released_micro_usdc FROM ledger.holds WHERE hold_id=$1), 0)::BIGINT")
        .bind(hold_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

struct Stack {
    pool: PgPool,
    ledger: LedgerClient<Channel>,
    refdata: RefDataClient<Channel>,
    contract: Contract,
    run: i64,
}

impl Stack {
    /// Places the hold the router would place for this order (opening cost + fee reserve)
    /// and inserts the order as already filled. Returns `(order_id, hold_id, fee_reserve)`.
    async fn filled_order(&self, user: &str, tag: &str, action: Action, price: i64, count: i64, opening: bool) -> (String, Option<String>, i64) {
        let order_id = format!("ord_fee_{}_{tag}", self.run);
        let opening_cost = fill_hold_amount(&self.contract, Side::Yes as i32, action as i32, price, count).unwrap();
        let reserve = order_fee_reserve(&self.contract, action as i32, price, count, opening_cost);
        let (hold_id, hold_amount) = if opening {
            let amount = opening_cost + reserve;
            let hold = self
                .ledger
                .clone()
                .place_hold(PlaceHoldRequest {
                    idempotency_key: format!("order:{order_id}:hold"),
                    user_id: user.to_owned(),
                    amount_micro_usdc: amount,
                    reason: format!("ORDER:{order_id}"),
                })
                .await
                .expect("place_hold")
                .into_inner();
            (Some(hold.hold_id), amount)
        } else {
            (None, 0)
        };
        sqlx::query("INSERT INTO orders.orders (order_id,user_id,client_order_id,ticker,side,action,price_ticks,count,filled_count,tif,status,hold_id,hold_amount_micro_usdc,opening_qty_reserved,closing_qty_reserved) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$8,1,'FILLED',$9,$10,$11,$12)")
            .bind(&order_id)
            .bind(user)
            .bind(&order_id)
            .bind(&self.contract.ticker)
            .bind(Side::Yes as i32)
            .bind(action as i32)
            .bind(price)
            .bind(count)
            .bind(&hold_id)
            .bind(hold_amount)
            .bind(if opening { count } else { 0 })
            .bind(if opening { 0 } else { count })
            .execute(&self.pool)
            .await
            .expect("insert order");
        (order_id, hold_id, if opening { reserve } else { 0 })
    }

    /// Inserts a fill the way `persist_fills` stamps it, posts it, settles its fees, then
    /// repeats both calls to prove a retry moves no more money. Returns the taker fee charged.
    #[allow(clippy::too_many_arguments)]
    async fn fill(&self, n: i64, maker: (&str, &str, Option<&str>, Action), taker: (&str, &str, Option<&str>, Action), price: i64, count: i64) -> i64 {
        let fill_id = format!("fill_fee_{}_{n}", self.run);
        sqlx::query("INSERT INTO orders.fills (fill_id,ticker,global_seq,contract_seq,maker_order_id,taker_order_id,maker_user_id,taker_user_id,maker_hold_id,taker_hold_id,maker_side,maker_action,taker_side,taker_action,price_ticks,count,aggressor_side,maker_fee_micro_usdc,taker_fee_micro_usdc) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$11,$13,$14,$15,$11,$16,$17)")
            .bind(&fill_id)
            .bind(&self.contract.ticker)
            .bind(self.run * 10 + n)
            .bind(n)
            .bind(maker.1)
            .bind(taker.1)
            .bind(maker.0)
            .bind(taker.0)
            .bind(maker.2)
            .bind(taker.2)
            .bind(Side::Yes as i32)
            .bind(maker.3 as i32)
            .bind(taker.3 as i32)
            .bind(price)
            .bind(count)
            .bind(0_i64)
            .bind(0_i64)
            .execute(&self.pool)
            .await
            .expect("insert fill");
        sqlx::query("INSERT INTO orders.fill_posting_outbox (fill_id) VALUES ($1)").bind(&fill_id).execute(&self.pool).await.unwrap();
        for attempt in 0..2 {
            let row = sqlx::query(&format!("{FILL_POSTING_SELECT} WHERE f.fill_id=$1")).bind(&fill_id).fetch_one(&self.pool).await.expect("posting row");
            posting::post_fill(&self.pool, &self.ledger, &self.contract, &row).await.unwrap_or_else(|e| panic!("post_fill attempt {attempt}: {e}"));
            posting::settle_fill_fees(&self.pool, &self.ledger, &self.contract, &row).await.unwrap_or_else(|e| panic!("settle_fill_fees attempt {attempt}: {e}"));
        }
        sqlx::query("UPDATE orders.fill_posting_outbox SET status='POSTED', posted_at=now() WHERE fill_id=$1").bind(&fill_id).execute(&self.pool).await.unwrap();
        // The fee actually charged, which posting also writes back onto the fill row.
        let charged: i64 = sqlx::query_scalar("SELECT fee_micro_usdc FROM orders.fill_fees WHERE fill_id=$1 AND party='taker'").bind(&fill_id).fetch_one(&self.pool).await.unwrap();
        let on_fill: i64 = sqlx::query_scalar("SELECT taker_fee_micro_usdc FROM orders.fills WHERE fill_id=$1").bind(&fill_id).fetch_one(&self.pool).await.unwrap();
        assert_eq!(on_fill, charged, "the fill row shows the fee that was charged");
        charged
    }

    async fn release(&self, order_id: &str) {
        release_order_remainder(&self.pool, &self.ledger, &self.refdata, order_id).await.expect("release remainder");
    }

    async fn fee_row(&self, n: i64, party: &str) -> (i64, i64, i64, bool) {
        let row = sqlx::query("SELECT fee_micro_usdc, from_hold_micro_usdc, from_cash_micro_usdc, executed_at IS NOT NULL AS executed FROM orders.fill_fees WHERE fill_id=$1 AND party=$2")
            .bind(format!("fill_fee_{}_{n}", self.run))
            .bind(party)
            .fetch_one(&self.pool)
            .await
            .expect("fee journal row");
        (row.get(0), row.get(1), row.get(2), row.get(3))
    }
}

#[tokio::test]
#[ignore]
async fn fees_are_reserved_charged_and_journalled() {
    let pool = PgPoolOptions::new().max_connections(5).connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let ledger = LedgerClient::new(Endpoint::from_shared(std::env::var("LEDGER_ADDR").unwrap()).unwrap().connect_lazy());
    let refdata = RefDataClient::new(Endpoint::from_static("http://127.0.0.1:1").connect_lazy());
    let run = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 1_000_000_000_000) as i64;
    let contract = Contract {
        ticker: format!("SX-FEEIT{run}"),
        kind: ContractKind::Binary as i32,
        tick_size: 1,
        min_price_ticks: 1,
        max_price_ticks: 99,
        ..Default::default()
    };
    let stack = Stack { pool: pool.clone(), ledger: ledger.clone(), refdata, contract, run };
    let schedule = FeeSchedule::current();
    println!("fee schedule under test: taker {} bps", schedule.taker_fee_bps);

    let (alice, bob, carol) = (format!("alice_{run}"), format!("bob_{run}"), format!("carol_{run}"));
    for user in [&alice, &bob, &carol] {
        ledger
            .clone()
            .admin_credit_deposit(AdminCreditDepositRequest { user_id: user.clone(), amount_micro_usdc: 100 * USDC, ..Default::default() })
            .await
            .expect("credit");
    }
    let escrow = posting::escrow_account(&stack.contract.ticker);
    let revenue_before = balance(&pool, FEE_REVENUE_ACCOUNT).await;

    // ---- 1. Opening fill: alice buys 10 YES at 51 from bob. Fee comes out of alice's hold. ----
    let (alice_buy, alice_hold, alice_reserve) = stack.filled_order(&alice, "alice_buy", Action::Buy, 51, 10, true).await;
    let (bob_sell, bob_hold, bob_reserve) = stack.filled_order(&bob, "bob_sell", Action::Sell, 51, 10, true).await;
    assert_eq!(alice_reserve, schedule.taker_fee_micro(5_100_000), "a YES buyer at 51 reserves the fee on 5.10");
    assert_eq!(bob_reserve, schedule.taker_fee_micro(4_900_000), "the other side pays 49 per contract and reserves the fee on 4.90");
    assert_eq!(cash(&pool, &alice).await, 100 * USDC - 5_100_000 - alice_reserve, "the reserve is held with the order");

    let fee1 = stack
        .fill(1, (&bob, &bob_sell, bob_hold.as_deref(), Action::Sell), (&alice, &alice_buy, alice_hold.as_deref(), Action::Buy), 51, 10)
        .await;
    stack.release(&alice_buy).await;
    stack.release(&bob_sell).await;

    assert_eq!(fee1, schedule.taker_fee_micro(binary_leg_basis_micro(true, 51, 10, 0)), "buying YES at 51 is charged on 51");
    assert_eq!(fee1, schedule.taker_fee_micro(5_100_000));
    assert_eq!(balance(&pool, &escrow).await, 10 * USDC, "both sides' opening cost is in escrow");
    assert_eq!(balance(&pool, FEE_REVENUE_ACCOUNT).await - revenue_before, fee1, "the fee is revenue, once, despite the retry");
    assert_eq!(cash(&pool, &alice).await, 100 * USDC - 5_100_000 - fee1, "taker paid cost + fee and nothing else");
    assert_eq!(cash(&pool, &bob).await, 100 * USDC - 4_900_000, "maker paid no fee; its unused reserve came back");
    assert_eq!(hold_remaining(&pool, alice_hold.as_deref().unwrap()).await, 0);
    assert_eq!(hold_remaining(&pool, bob_hold.as_deref().unwrap()).await, 0);
    assert_eq!(stack.fee_row(1, "taker").await, (fee1, fee1, 0, true), "taker fee journalled, taken from the hold");
    assert_eq!(stack.fee_row(1, "maker").await, (0, 0, 0, true), "the maker's zero fee is journalled too");

    // ---- 2. Closing fill: alice sells her 10 YES at 55 to carol. No hold: fee from cash. ----
    let (alice_sell, _, _) = stack.filled_order(&alice, "alice_sell", Action::Sell, 55, 10, false).await;
    let (carol_buy, carol_hold, _) = stack.filled_order(&carol, "carol_buy", Action::Buy, 55, 10, true).await;
    let fee2 = stack.fill(2, (&carol, &carol_buy, carol_hold.as_deref(), Action::Buy), (&alice, &alice_sell, None, Action::Sell), 55, 10).await;
    stack.release(&alice_sell).await;
    stack.release(&carol_buy).await;

    assert_eq!(fee2, schedule.taker_fee_micro(binary_leg_basis_micro(false, 55, 0, 10)), "selling YES you hold at 55 is charged on 55");
    assert_eq!(fee2, schedule.taker_fee_micro(5_500_000));
    assert_eq!(balance(&pool, &escrow).await, 10 * USDC, "carol's cost in, alice's proceeds out");
    assert_eq!(balance(&pool, FEE_REVENUE_ACCOUNT).await - revenue_before, fee1 + fee2);
    assert_eq!(cash(&pool, &alice).await, 100 * USDC - 5_100_000 - fee1 + 5_500_000 - fee2, "proceeds in, fee out of cash");
    assert_eq!(cash(&pool, &carol).await, 100 * USDC - 5_500_000, "maker pays cost only; reserve released");
    assert_eq!(stack.fee_row(2, "taker").await, (fee2, 0, fee2, true), "no hold on a closing order: fee from cash");
    assert_eq!(stack.fee_row(2, "maker").await, (0, 0, 0, true));

    // ---- 3. Buying NO: erin buys 10 NO at 49, booked as a sale of YES at 51 against frank's bid. ----
    // She pays 49 per contract, so her fee is on 4.90 USDC, not on the 5.10 YES price.
    let (erin, frank) = (format!("erin_{run}"), format!("frank_{run}"));
    for user in [&erin, &frank] {
        ledger.clone().admin_credit_deposit(AdminCreditDepositRequest { user_id: user.clone(), amount_micro_usdc: 100 * USDC, ..Default::default() }).await.expect("credit");
    }
    let (erin_no, erin_hold, erin_reserve) = stack.filled_order(&erin, "erin_no", Action::Sell, 51, 10, true).await;
    let (frank_yes, frank_hold, _) = stack.filled_order(&frank, "frank_yes", Action::Buy, 51, 10, true).await;
    assert_eq!(erin_reserve, schedule.taker_fee_micro(4_900_000), "the NO buyer reserves the fee on the NO price");
    let fee3 = stack.fill(3, (&frank, &frank_yes, frank_hold.as_deref(), Action::Buy), (&erin, &erin_no, erin_hold.as_deref(), Action::Sell), 51, 10).await;
    stack.release(&erin_no).await;
    stack.release(&frank_yes).await;

    assert_eq!(fee3, schedule.taker_fee_micro(4_900_000), "buying NO at 49 is charged on 49, not on 51");
    assert_eq!(cash(&pool, &erin).await, 100 * USDC - 4_900_000 - fee3);
    assert_eq!(cash(&pool, &frank).await, 100 * USDC - 5_100_000, "the YES maker pays cost only");
    assert_eq!(hold_remaining(&pool, erin_hold.as_deref().unwrap()).await, 0, "cost and fee used the hold exactly");
    assert_eq!(stack.fee_row(3, "taker").await, (fee3, fee3, 0, true));
    assert_eq!(balance(&pool, FEE_REVENUE_ACCOUNT).await - revenue_before, fee1 + fee2 + fee3);
    assert_eq!(balance(&pool, &escrow).await, 20 * USDC, "erin's 4.90 and frank's 5.10 joined the first pair");

    // Every fill leg has exactly one journal row, zero or not.
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders.fill_fees WHERE fill_id LIKE $1").bind(format!("fill_fee_{run}_%")).fetch_one(&pool).await.unwrap();
    assert_eq!(rows, 6);
    println!("ok: fee_yes_buy={fee1} fee_yes_sell={fee2} fee_no_buy={fee3} revenue+={} alice_cash={} erin_cash={}", fee1 + fee2 + fee3, cash(&pool, &alice).await, cash(&pool, &erin).await);
}

/// Maker incentives: two makers earn on the notional they provided, a self-trade earns
/// nothing, a second run pays nothing more, and a dry run moves no money.
///
/// ```text
/// DATABASE_URL=... LEDGER_ADDR=... MAKER_INCENTIVE_BPS=20 \
///   cargo test -p order-router fee_it::maker_incentives -- --ignored --nocapture --test-threads=1
/// ```
#[tokio::test]
#[ignore]
async fn maker_incentives_are_paid_once() {
    let pool = PgPoolOptions::new().max_connections(5).connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let ledger = LedgerClient::new(Endpoint::from_shared(std::env::var("LEDGER_ADDR").unwrap()).unwrap().connect_lazy());
    let refdata = RefDataClient::new(Endpoint::from_static("http://127.0.0.1:1").connect_lazy());
    let run = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 1_000_000_000_000) as i64 + 1;
    let contract = Contract { ticker: format!("SX-INCIT{run}"), kind: ContractKind::Binary as i32, tick_size: 1, min_price_ticks: 1, max_price_ticks: 99, ..Default::default() };
    let stack = Stack { pool: pool.clone(), ledger: ledger.clone(), refdata, contract, run };
    let schedule = FeeSchedule::current();
    println!("schedule under test: taker {} bps, maker incentive {} bps", schedule.taker_fee_bps, schedule.maker_incentive_bps);

    let (alice, bob, carol, dave) = (format!("alice_{run}"), format!("bob_{run}"), format!("carol_{run}"), format!("dave_{run}"));
    for user in [&alice, &bob, &carol, &dave] {
        ledger.clone().admin_credit_deposit(AdminCreditDepositRequest { user_id: user.clone(), amount_micro_usdc: 100 * USDC, ..Default::default() }).await.expect("credit");
    }

    // bob makes the other side of a YES buy at 51, paying 49 a contract (4.90 USDC of his own
    // notional); carol makes a YES bid at 55 (5.50 USDC); dave trades with himself.
    let (alice_buy, alice_hold, _) = stack.filled_order(&alice, "alice_buy", Action::Buy, 51, 10, true).await;
    let (bob_sell, bob_hold, _) = stack.filled_order(&bob, "bob_sell", Action::Sell, 51, 10, true).await;
    stack.fill(1, (&bob, &bob_sell, bob_hold.as_deref(), Action::Sell), (&alice, &alice_buy, alice_hold.as_deref(), Action::Buy), 51, 10).await;
    let (alice_sell, _, _) = stack.filled_order(&alice, "alice_sell", Action::Sell, 55, 10, false).await;
    let (carol_buy, carol_hold, _) = stack.filled_order(&carol, "carol_buy", Action::Buy, 55, 10, true).await;
    stack.fill(2, (&carol, &carol_buy, carol_hold.as_deref(), Action::Buy), (&alice, &alice_sell, None, Action::Sell), 55, 10).await;
    let (dave_buy, dave_buy_hold, _) = stack.filled_order(&dave, "dave_buy", Action::Buy, 50, 10, true).await;
    let (dave_sell, dave_sell_hold, _) = stack.filled_order(&dave, "dave_sell", Action::Sell, 50, 10, true).await;
    stack.fill(3, (&dave, &dave_sell, dave_sell_hold.as_deref(), Action::Sell), (&dave, &dave_buy, dave_buy_hold.as_deref(), Action::Buy), 50, 10).await;
    for order in [&alice_buy, &bob_sell, &alice_sell, &carol_buy, &dave_buy, &dave_sell] {
        stack.release(order).await;
    }

    let today = chrono::Utc::now().date_naive();
    let (bob_before, carol_before, dave_before) = (cash(&pool, &bob).await, cash(&pool, &carol).await, cash(&pool, &dave).await);
    let expense_before = balance(&pool, MAKER_INCENTIVE_EXPENSE_ACCOUNT).await;
    let bob_due = schedule.maker_incentive_micro(4_900_000);
    let carol_due = schedule.maker_incentive_micro(5_500_000);
    assert_eq!(incentives::unposted_fills(&pool, today).await.unwrap(), 0, "every fill of the day is posted");

    // Dry run: reports the amounts, moves nothing, writes nothing.
    let dry = incentives::pay_maker_incentives(&pool, &ledger, today, false).await.unwrap();
    let mine = |report: &incentives::IncentiveReport, user: &str| report.rows.iter().find(|row| row.user_id == user).cloned();
    assert_eq!(mine(&dry, &bob).unwrap().incentive_micro_usdc, bob_due);
    assert_eq!(mine(&dry, &carol).unwrap().incentive_micro_usdc, carol_due);
    assert!(mine(&dry, &dave).is_none(), "a trade against yourself earns no incentive");
    assert!(mine(&dry, &alice).is_none(), "takers earn nothing");
    assert_eq!(cash(&pool, &bob).await, bob_before);
    let journalled: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders.maker_incentives WHERE incentive_date=$1 AND user_id = ANY($2)").bind(today).bind(vec![bob.clone(), carol.clone()]).fetch_one(&pool).await.unwrap();
    assert_eq!(journalled, 0);

    // Apply: each maker is paid once.
    let first = incentives::pay_maker_incentives(&pool, &ledger, today, true).await.unwrap();
    assert!(mine(&first, &bob).unwrap().paid_now);
    assert_eq!(cash(&pool, &bob).await, bob_before + bob_due);
    assert_eq!(cash(&pool, &carol).await, carol_before + carol_due);
    assert_eq!(cash(&pool, &dave).await, dave_before);

    // Second run: already paid, no more money.
    let second = incentives::pay_maker_incentives(&pool, &ledger, today, true).await.unwrap();
    assert!(mine(&second, &bob).unwrap().already_paid && !mine(&second, &bob).unwrap().paid_now);
    assert_eq!(second.paid_now_total(), 0);
    assert_eq!(cash(&pool, &bob).await, bob_before + bob_due, "paying a day twice is a no-op");
    assert_eq!(cash(&pool, &carol).await, carol_before + carol_due);

    // The journal has one row per maker, zero or not, marked paid.
    let row = sqlx::query("SELECT maker_notional_micro_usdc, maker_fills, incentive_micro_usdc, paid_at IS NOT NULL AS paid FROM orders.maker_incentives WHERE incentive_date=$1 AND user_id=$2").bind(today).bind(&bob).fetch_one(&pool).await.unwrap();
    assert_eq!((row.get::<i64, _>(0), row.get::<i64, _>(1), row.get::<i64, _>(2), row.get::<bool, _>(3)), (4_900_000, 1, bob_due, true));
    // Other makers in this database on the same day are paid by the same run, so only check
    // that the expense account moved by at least this test's share.
    let expense_delta = (balance(&pool, MAKER_INCENTIVE_EXPENSE_ACCOUNT).await - expense_before).abs();
    assert!(expense_delta >= bob_due + carol_due, "expense account carries the cost: {expense_delta}");
    println!("ok: bob +{bob_due} carol +{carol_due} dave +0 expense moved {expense_delta}");
}
