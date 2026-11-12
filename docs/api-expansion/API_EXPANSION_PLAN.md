# SarvaEX API Expansion — Implementation Plan

Status legend: ✅ implemented in this change · 🔜 designed here, next change · ⬜ later

Design decisions, the alternatives considered, and every edge case and warning are in
`API_EXPANSION_DESIGN.md`. Companion to the gap analysis ("SarvaEX API expansion: gap analysis against Kalshi,
Polymarket, Lighter and Hyperliquid"). Decisions taken 10 Nov 2026 and assumed throughout:

1. **Fees** — takers pay a flat percentage fee, **0 % at launch**, raised later by editing one
   number; makers pay nothing and receive a volume-based incentive, also one number.
2. **Trigger orders** — built for **futures only**.
3. **Per-key caps** — enforced in **both `gw-rest` and `order-router`** from one shared rule.

## 0. Ground rules

- Additive only under `/v1`; no existing request or response changes shape.
- Every mutation keeps `Idempotency-Key`; every error keeps `{error:{code,message}}`;
  rejected orders stay `OrderResponse` bodies with `reject_code`.
- Integers everywhere (ticks, counts, micro-USDC, basis points).
- A feature is done when it has: route + handler, `API.md` entry, unit tests, and (where it
  moves money) an `e2e_it` case.

## 1. What already exists and what does not (verified in code)

| Capability | State in the repo |
|---|---|
| `AmendOrder` | Implemented in `order-router` and `me-core`, **not routed**. The router refuses any amend that changes the hold (`HOLD_RECONCILIATION_REQUIRED`) or touches a margined event (`AMEND_NOT_SUPPORTED`), so in practice only no-op amends succeed today. |
| Fees | `me-core/src/engine.cpp` writes `maker_fee = taker_fee = 0` on every fill; `orders.fills` and the ledger carry the columns; nothing charges or configures a fee. |
| API-key limits | Keys have scopes and expiry only (`auth.api_keys`); `sarvex-auth` caches `{user_id, scopes, expires_at}` in memory. |
| Market data | Book snapshot, fills by sequence, open interest. No candles, no stats, no time filters on public fills. |
| Exchange metadata | `/healthz`, `/readyz`, `/v1/health/overview` only. |
| Order hold sizing | `risk-svc.PreTradeCheck` returns `required_hold_micro_usdc`; `order-router` places it; `posting.rs` commits opening cost from the hold and pays closing proceeds from escrow. |

## 2. Phase A — implemented in this change ✅

### A1. Fee schedule (`services/crates/sarvex-domain/src/fees.rs`)

Single source of truth:

```rust
pub const TAKER_FEE_BPS: i64 = 0;          // 0 % at launch; 50 = 0.50 %
pub const MAKER_FEE_BPS: i64 = 0;          // makers never pay
pub const MAKER_INCENTIVE_BPS: i64 = 0;    // % of maker volume paid as incentive
```

- `FeeSchedule::current()` returns the constants, each overridable by an env var of the same
  name (emergency change without a build). Values are clamped to 0–1000 bps.
- Fee basis = the price of the side traded. Binary (`binary_leg_basis_micro`): what the leg
  pays to open plus what it receives to close — buy YES at 51 → 51¢, buy NO at 49 → 49¢,
  sell YES held at 55 → 55¢. Futures: `price × tick_value × count`.
- `fee_micro(notional, bps)` rounds **up** to the micro so the exchange never under-collects.
- `order-router` stamps `maker_fee_micro_usdc` / `taker_fee_micro_usdc` on each fill in
  `persist_fills` from the schedule (the engine's hard-coded 0 is ignored), so fills, the
  execution event, `GET /v1/account/fills` and the order response all carry the real fee.
- **Reserve.** When the router places an order's hold it adds the worst-case taker fee:
  `hold = risk.required_hold_micro_usdc + order_fee_reserve`. A binary order reserves the fee on
  the opening cost the hold covers; a futures order on its worst-case notional (a short on the
  contract's maximum price). Amend compares against the same sum. At 0 bps the
  reserve is 0.
- **Charge.** After a fill's money has moved, `posting::settle_fill_fees` commits the fee from
  the order's hold when the hold has room and otherwise takes it from cash (closing fills and
  margined orders have no hold), crediting `REVENUE:TRADING_FEES`. The split is stored before
  money moves and reused on retry; the two ledger calls have their own idempotency keys
  (`fill:{id}:{party}:fee`, `fill:{id}:{party}:fee-cash`). Unused reserve goes back with the
  order's remainder release.
- **Zero fees are recorded.** Every fill leg gets a row in `orders.fill_fees` (migration
  `000024`): notional, bps, fee, how much came from the hold and from cash, and when it was
  posted. A zero fee is a row with `fee_micro_usdc = 0`, marked executed, and nothing is posted
  to the double-entry ledger, because `ledger.entries` requires `amount_micro_usdc > 0` and
  `ledger-svc` rejects non-positive amounts. That invariant is deliberately left alone: the
  journal is the record of "this fill was charged 0", and the ledger keeps only real money
  movements.
- The revenue account is `REVENUE:TRADING_FEES` (same convention as the existing
  `REVENUE:SETTLEMENT_ROUNDING`), created by migration `000024` with type `REVENUE`. It must be
  created up front: `ledger-svc` would otherwise create an unknown commit destination as a
  `LIABILITY` account.
- `GET /v1/fees` returns the schedule; `GET /v1/account/fees` returns the caller's 30-day maker
  and taker volume and fees paid.
- **Maker incentive** ✅ (`order-router/src/incentives.rs`, migration `000025`). Once a UTC
  day is complete, each maker's notional for that day is summed from the fee journal and
  paid in one ledger transaction per maker, `EXPENSE:MAKER_INCENTIVES` → the maker's cash,
  amount `notional × MAKER_INCENTIVE_BPS / 10 000` rounded down.
  - Run it by hand or from cron:
    `order-router pay-maker-incentives [YYYY-MM-DD|yesterday] [--apply] [--force]`.
    Without `--apply` it prints what it would pay. Or set `MAKER_INCENTIVE_AUTOPAY=true` and
    the router pays yesterday on its own (checks every ten minutes).
  - It refuses a day that is not over, and a day whose fills are not all posted yet
    (`--force` overrides both).
  - Paying a day twice is impossible: the amount is stored in `orders.maker_incentives`
    (one row per maker per day) before money moves and reused afterwards, and the ledger key
    `maker-incentive:{date}:{user}` is unique per day. If the rate is changed later, days
    already planned keep the rate they were planned at.
  - A trade a user makes against themselves earns nothing, whether it is one order or two.
  - A maker whose payout fails (for example no cash account) is reported, left unpaid and
    retried by the next run; the other makers are still paid. The CLI exits non-zero.
  - A zero incentive is recorded as a row with 0, marked paid, and nothing is posted — the
    same rule as zero fees.
  - `GET /v1/account/incentives` lists the caller's daily incentives; the credit also shows
    in `GET /v1/account/activity` as a `cash` item with `reason_code: MAKER_INCENTIVE`.
  - Incentives start from fills posted after this change is deployed, because the notional
    comes from the fee journal.

**Raising the fee is now one number.** The three prerequisites are done:

1. ✅ Ledger account `REVENUE:TRADING_FEES` — migration `000024`.
2. ✅ Fee reserved in the order hold and committed from it, cash fallback for fills without a
   hold.
3. ✅ Verified at `TAKER_FEE_BPS=50` against a real `ledger-svc` and Postgres 16
   (`order-router/src/fee_it.rs`): alice buys 10 YES at 51 from bob, then sells them at 55 to
   carol, and erin buys 10 NO at 49. Results: fee 25 500 micro committed from alice's hold,
   fee 27 500 taken from her cash on the closing fill, fee 24 500 for erin (charged on the NO
   price), revenue account +77 500 with type `REVENUE`, escrow 10.00 USDC
   after each fill, bob 95.10 and carol 94.50 USDC (makers pay nothing and get their reserve
   back), every hold fully drained, and a deliberate second posting of each fill moved
   nothing. The same test at 0 bps: no `FILL_FEE` transaction, four journal rows of zero.

Still worth doing before a non-zero fee goes live: run the full-stack `e2e_it` (router,
engine, risk, ledger) with the fee on, since `fee_it` exercises the posting path directly and
not order entry through `me-core`; and note that a margined (cross-margin) order has no hold,
so its fee comes from cash and a fill posting will retry until the cash is there.

### A2. Per-key caps (`services/crates/sarvex-domain/src/guards.rs`)

```rust
pub struct KeyLimits {
    pub read_only: bool,
    pub max_order_notional_micro_usdc: Option<i64>,
    pub max_order_count: Option<i64>,
    pub max_daily_notional_micro_usdc: Option<i64>,
    pub allowed_tickers: Vec<String>,
    pub allowed_event_tickers: Vec<String>,
    pub ip_allowlist: Vec<String>,
}
pub fn check_order(limits, order_ctx) -> Result<(), GuardViolation>   // the one rule
```

- Storage: `auth.api_keys.limits JSONB` (migration `000022`).
- `sarvex-auth`: `ApiKeyRecord` and `Principal` carry `key_id` and `limits_json`.
- **Gateway (first line):** `gw-rest` checks `check_order` before calling the router and
  returns `403 KEY_LIMIT_EXCEEDED` naming the limit; it also enforces `read_only` on every
  mutating route and `ip_allowlist` on every request made with that key.
- **Router (authority):** `SubmitOrderRequest` gains `api_key_id = 14` and
  `key_limits_json = 15`; `order-router.submit_order` runs the same `check_order` and rejects
  with `reject_code: KEY_LIMIT_EXCEEDED`. No database lookup; limits travel in the request.
  Daily notional is tracked per key in `orders.key_daily_usage` (migration `000022`).
- API: `POST /v1/account/api-keys` accepts `limits`; `PATCH /v1/account/api-keys/{key_id}/limits`
  changes them; both return the stored limits. A key cannot widen its own limits: only a
  Bearer session (or a key with `*`) may create or patch keys with fewer restrictions.

### A3. Trading endpoints

| Route | Behaviour |
|---|---|
| `POST /v1/orders/{id}/amend` `{price_ticks?, count?, allow_cancel_replace?=true}` | Calls `AmendOrder`. If the router answers `HOLD_RECONCILIATION_REQUIRED` or `AMEND_NOT_SUPPORTED` and `allow_cancel_replace` is true, cancels the order and submits a replacement with the remaining count (new `order_id`, queue priority lost); response carries `"amended_via": "IN_PLACE" \| "CANCEL_REPLACE"`. In-place hold reconciliation in the router is 🔜. |
| `POST /v1/orders/batch` `{orders:[1–20]}` | Each order runs the same path as `POST /v1/orders` with idempotency key `<Idempotency-Key>:<index>`; returns `{results:[{index, status, body}]}` in order. Not atomic. |
| `POST /v1/orders/cancel-batch` `{order_ids:[1–50]}` | Per-id cancel; `{cancelled:[…], failed:[{order_id, reject_code}]}`. |
| `POST /v1/orders/cancel-all` `{ticker?}` | Pages `OPEN`/`PARTIAL`/`PENDING` orders and cancels each. |
| `POST /v1/positions/{ticker}/close` `{count?, price_ticks?}` | Reads the position, submits a reduce-only IOC market order (or limit when `price_ticks` is given) on the closing side. |
| `POST /v1/account/cancel-after` `{seconds: 0–3600}` | Dead man's switch. Stores `gateway.cancel_after(user_id, fire_at)`; a gateway task fires due rows every second and cancels all working orders. `0` disarms. `GET` returns the current state. |

### A4. Market data and metadata

| Route | Source |
|---|---|
| `GET /v1/time` | gateway clock |
| `GET /v1/exchange/status` | `gateway.exchange_status` single row (`trading_active`, `message`), defaults to active |
| `GET /v1/exchange/schedule` | contracts closing in the next 7 days from `refdata`, plus the status row |
| `GET /v1/fees`, `GET /v1/account/fees` | A1 |
| `GET /v1/markets/{t}/trades?from_ts&to_ts&limit` | `orders.fills` by time (public columns only) |
| `GET /v1/markets/{t}/candles?interval=1m\|5m\|15m\|1h\|4h\|1d&from&to&limit≤1000` | SQL aggregation over `orders.fills` (`date_bin`): open/high/low/close, volume, trades, VWAP, in ticks |
| `GET /v1/markets/{t}/stats`, `GET /v1/markets/stats?tickers=` | last price, 24 h volume/trades/high/low/change from `orders.fills`; best bid/ask from `me-core` for the single-ticker form |
| `GET /v1/account/settlements` | `settlement.settlement_payouts ⋈ settlement.settlements` for the caller |

Candles and stats are computed from the fills table on read. That is correct and fast at
today's volume (indexed by `ticker, global_seq` and `created_at`); the move to a
`marketdata-svc` rollup is Phase B.

### A5. Files touched

```
proto/sarvex/v1/order.proto                         + api_key_id, key_limits_json
services/crates/sarvex-domain/src/{fees,guards}.rs   new, unit-tested
services/crates/sarvex-auth/src/lib.rs               key_id + limits on Principal
services/migrations/000022_api_expansion.{up,down}.sql
services/gw-rest/src/expansion.rs                    all new handlers
services/gw-rest/src/main.rs                         execute_order() refactor, routes, key guard
services/order-router/src/main.rs                    guard authority, fee stamp
services/order-router/src/posting.rs                 fee settlement (hold, cash, journal)
services/order-router/src/fee_it.rs                  fee + incentive integration tests (ignored by default)
services/order-router/src/incentives.rs              maker incentive job, CLI and autopay
services/migrations/000025_maker_incentives.{up,down}.sql
services/migrations/000024_trading_fees.{up,down}.sql
API.md                                              new sections
```

## 3. Phase B — WebSocket channels, expiry, batch reads, activity ✅ (second change)

### B1. WebSocket channels (`services/gw-ws/src/channels.rs`, migration `000023`)

| Channel | Auth | Source | Frame |
|---|---|---|---|
| `orders` | yes | Postgres `NOTIFY order_events` from a trigger on `orders.orders` | `order_update` |
| `lifecycle` | no | `NOTIFY market_lifecycle` from a trigger on `refdata.contracts.state` | `market_lifecycle` |
| `ticker` | no | NATS `md.trade.<ticker>` (or `md.trade.*`), 24h window seeded and refreshed from `orders.fills` every 60 s | `ticker` |
| `candles` | no | NATS `md.trade.<ticker>`, current bucket seeded from `orders.fills` | `candle` (`closed: true` when a bucket ends) |

Why triggers rather than publishes from the services: an order row is changed by the router's
submit, cancel and fill paths, the pending-order reconciler, the new expiry sweeper, and
contracts are closed by SQL and by the close cron. A trigger covers every writer with one
definition and cannot be forgotten by a new code path. `gw-ws` runs one `PgListener` and fans
events out over a broadcast channel; each subscription filters by user (orders) and ticker.
The user id never leaves the gateway.

Trade-off: `NOTIFY` adds a small cost to every order write and Postgres serialises
notifying commits. At today's rates (tens of orders per second) this is negligible; if order
flow grows by orders of magnitude, move `orders` to a NATS subject published by
`order-router` (same frame, no client change).

`ticker` and `candles` are computed in the gateway from trades. They are indicative
(the 24h window is refreshed every 60 s, candles are bucketed by arrival time);
`GET /v1/markets/{t}/stats` and `/candles` remain authoritative.

`docs/asyncapi/sarvaex-ws.yaml` describes the four subscribe messages and four frames, and
`frontend/src/ws/spec.generated.json` is regenerated, so the WebSocket Playground and
Reference show them with no UI change. The dev mock (`npm run mock:ws`) emits sample frames.

### B2. Order expiry sweeper (`order-router`)

`run_order_expiry_sweeper` runs every second: selects `OPEN`/`PARTIAL` orders with
`expires_at <= now()` (partial index `idx_orders_expiring`), cancels each in `me-core`, marks
it `EXPIRED` with `expired_count = count − filled − cancelled` under a status guard, and
releases the hold through the existing `release_order_remainder`. An order the engine will
not cancel (already filled, or outcome unknown) is retried after 30 s rather than every
second. Before this change `expires_at` was stored but never acted on.

### B3. Batch reads

`GET /v1/orderbooks?tickers=…&depth=` — up to 20 books fetched concurrently, same body per
ticker as the single-market route, per-ticker errors reported instead of failing the call.

### B4. Activity feed

`GET /v1/account/activity` — fills, order updates, settlement payouts and cash movements in
one newest-first feed. Each source is read with the same window and limit, then merged, so
the query is bounded by `4 × limit` rows however active the account. Pagination by `next_to`.
Order items are the order's latest state (one per order), not a full status history; the
`orders` WebSocket channel is the live history.

### Still to do in this phase 🔜

- `marketdata-svc` rollup table for candles and statistics (REST handlers currently
  aggregate `orders.fills` on read).
- `include=stats` on `GET /v1/markets`.
- `tickers:[…]` multi-subscribe in one command.

## 3a. Exchange controls ✅ (fifth change)

- **Exchange mode** — `OPEN` / `CANCEL_ONLY` / `CLOSED` with scheduled maintenance windows,
  enforced by `gw-rest` and by `order-router` (authority), announced on the `exchange`
  WebSocket channel, set with `order-router exchange-mode …`. Migration `000026`.
- **Dead man's switch moved into `order-router`** so it fires with the gateway down, keeps
  trying while the engine is unreachable, and is refreshed by every order the user places.
  New WebSocket operation `cancel_on_disconnect`.
- **Batches cost one rate-limit unit per order** (`orders/batch`, `orders/cancel-batch`).
- **Fee on the side traded** and **amend keeps expiry and self-trade setting** (see
  `API_EXPANSION_DESIGN.md` D3 and §3.4).

Verified with a live `order-router` and Postgres 16: every mode over gRPC including a
maintenance window starting and ending, the NOTIFY announcement, and four dead man's switch
cases. Not verified: cancels reaching the matching engine, and the gateway's `503` path
under real HTTP requests.

## 4. Phase C — trigger orders for futures 🔜

**Scope:** `STOP_MARKET`, `STOP_LIMIT`, `TAKE_PROFIT`, `TAKE_PROFIT_LIMIT` on `SCALAR`
contracts; `attach: {take_profit_ticks, stop_loss_ticks}` on a parent order. Binaries are
rejected with `TRIGGER_NOT_SUPPORTED`.

- **Model:** table `orders.trigger_orders(trigger_id, user_id, ticker, side, action,
  order_type, trigger_price_ticks, limit_price_ticks, count, reduce_only, status
  [PENDING|FIRED|CANCELLED|REJECTED|EXPIRED], parent_order_id, child_order_id,
  client_order_id, api_key_id, key_limits_json, created_at, fired_at, expires_at)`.
- **Arming:** `POST /v1/orders` with a trigger `order_type` validates like a normal order
  (kind, tick grid, key caps) but places **no hold** and does not touch the book; returns an
  `Order` with `status: TRIGGER_PENDING`. Attached TP/SL arm when the parent first fills,
  sized to the filled count, `reduce_only = true`, and cancel each other (OCO).
- **Trigger rule:** evaluated in `order-router` on every `market_trade` for the ticker:
  stop on a long-closing order fires when `last ≤ trigger`; on a short-closing order when
  `last ≥ trigger`; take-profit is the mirror. `trigger_on: LAST` only in v1.
- **Firing:** a normal `SubmitOrder` (market = IOC at protection price, or the limit) with
  idempotency key `trigger:{trigger_id}`, so a crash between "mark fired" and "submit"
  replays safely. Risk and holds are taken at fire time; an insufficient-funds rejection
  marks the trigger `REJECTED` and emits a notification.
- **Recovery:** on router start, load `PENDING` triggers and compare with the last trade
  price per ticker; fire any that were crossed while down.
- **API:** `GET /v1/orders?status=TRIGGER_PENDING`, `POST /v1/orders/{id}/cancel` works on
  trigger ids, cancel-all includes them, dead man's switch cancels them.
- **Tests:** unit tests for the trigger predicate (all four types × long/short), OCO
  behaviour, replay after crash; `e2e_it` stop-market on a futures book.

## 5. Phase D — agent safety and portfolio 🔜

`GET/PUT /v1/account/limits` (tighten-only over `risk.UpdateUserLimits`),
`GET /v1/account/portfolio` (equity snapshots), notifications (table + WS channel), RFQ
listing (`rfq-svc.ListRfqs`), `X-RateLimit-*` headers.

## 6. Phase E — discovery ⬜

Tags, server-side search and `sort=volume_24h`, calendar of resolutions and data
releases, market-detail enrichment, leaderboard, webhooks.

## 7. Dependencies and risks

| Item | Risk | Mitigation |
|---|---|---|
| Close-path fix in `refdata-svc` | Lifecycle events and settlement history are empty until contracts can really close and settle | Do before Phase B item 3 |
| Fee > 0 on margined orders | No hold to reserve in; fee comes from cash and the fill posting retries until cash is there | Verified for hold-backed and closing fills at 50 bps; run full-stack `e2e_it` with the fee on before go-live |
| Amend via cancel-replace | Cancel succeeds, replacement rejected → user has no order | Response reports both legs; `allow_cancel_replace=false` opts out |
| In-memory API-key cache in `gw-rest` | A second gateway replica will not see new keys or patched limits | Reload on miss (already listed as a follow-up); limits are re-read on PATCH in the handling instance |
| Candles on read | Slow on very active tickers | `limit ≤ 1000`, time-bounded query, Phase B rollup |

## 8. Verification for this change

- `cargo test -p sarvex-domain` — 30 passed (10 new: fee maths and rounding, every guard
  rule, fail-closed JSON, child keys cannot widen limits).
- `cargo test -p gw-rest` — 16 passed (6 new: batch validation, candle intervals, closing
  order side, client IP, limits parsing, fee JSON).
- `cargo test -p order-router` — 7 passed (1 new: key notional matches hold sizing), `e2e_it`
  ignored as before (needs the stack).
- Second change: `cargo test -p gw-ws` — 17 passed (6 new: order events reach only their
  owner, frames hide the user id, lifecycle filter, buckets, candle roll-over, ticker
  statistics); `gw-rest` 19 (3 more: ticker lists, activity types, activity items);
  `order-router` 8 (1 more: expiry action); frontend `specModel.test.js` 7 passed.
- Third change (fees): `sarvex-domain` 32 passed (2 more: fee reserve covers the worst fill,
  fee split prefers the hold); `fee_it` passed at 50 bps and at 0 bps against a real
  `ledger-svc` + Postgres 16.
- Fourth change (maker incentive): `order-router` 10 unit tests passed (2 more: date
  handling, report totals). Against a real `ledger-svc` + Postgres 16 at
  `MAKER_INCENTIVE_BPS=20`: bob made 5.10 USDC of notional and received 10 200 micro, carol
  made 5.50 and received 11 000, a user trading with himself received nothing, the dry run
  moved nothing, and a second run paid nothing more. The real binary was run as
  `order-router pay-maker-incentives`: default date, refusal of today without `--force`,
  dry run, `--apply`, and a re-run; a maker with no cash account was reported as failed
  without stopping the others. Ledger check: 10 paid journal rows, exactly 10
  `MAKER_INCENTIVE` transactions, each `DR EXPENSE:MAKER_INCENTIVES / CR <maker> cash`.
- **Database validation on Postgres 16.** All 25 migrations applied in order on an empty
  database with zero failures, seeds loaded, and every new SQL statement was extracted from
  the Rust sources and executed with test data: trades, candles (1m and 1d), statistics,
  schedule, account fees, settlements, the activity feed (all types, single type, ticker
  filter, window + limit), dead man's switch arm/touch/read/sweep/disarm, API keys with
  limits (create, load, patch), ticker and candle seeds for gw-ws, the expiry sweep and its
  status guard, key daily usage, and the fee journal. The `orders` and `lifecycle` triggers
  emitted the expected NOTIFY payloads and stayed silent on bookkeeping-only updates.
  One bug was found and fixed this way: the fee-journal insert had an ambiguous parameter
  type.
- `cargo check --workspace --tests` — clean, zero new warnings.
- Not run here: anything that needs `me-core`, NATS, `risk-svc` or `refdata-svc` — order
  entry end to end, the WebSocket feeds live, the sweeper against the engine. Run the manual
  list below against docker compose before deploying.
- Manual, against docker compose: amend (both paths), batch of 3 with one invalid, cancel-all,
  close position, cancel-after 5 s, candles after a few fills, a key with
  `max_order_count: 5` rejected at the gateway and (calling the router directly) at the router.
