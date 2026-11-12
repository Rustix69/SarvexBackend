# SarvaEX API Expansion — Design Reference

The single reference for the whole API expansion: what was built, every decision taken and
the options that were on the table, the code behind each feature, every edge case and
warning, how to operate it, and what was and was not verified.

Related files: `API_EXPANSION_PLAN.md` (phases and what is next), `API.md` (how to call the
API), `docs/asyncapi/sarvaex-ws.yaml` (WebSocket contract).

Conventions in this file: ⚠️ marks something that can surprise an operator or cost money.
"bps" is basis points (100 bps = 1%). "micro" is micro-USDC (1 USDC = 1 000 000 micro).
Binary prices are in ticks of 1¢ on a 1 USDC payout.

## Contents

1. What was built
2. Decisions taken by the SarvaEX team
3. Code map
4. Design decisions and the alternatives considered
5. Edge cases and warnings, feature by feature
6. Operating it
7. Deployment, compatibility and rollback
8. What was verified, and how
9. Known gaps and what comes next

---

## 1. What was built

Against the gap analysis ("SarvaEX API expansion: gap analysis against Kalshi, Polymarket,
Lighter and Hyperliquid"):

| Gap analysis item | Status |
|---|---|
| 1.1 Amend order | Built (in place when possible, otherwise cancel and replace) |
| 1.2 Batch place | Built |
| 1.3 Batch cancel, cancel-all | Built |
| 1.4 Candles | Built (computed from fills on read) |
| 1.5 Market statistics | Built (per market and many markets) |
| 1.6 Trades by time | Built (per market) |
| 1.7 Exchange status, schedule, server time, fees | Built; exchange status is now a real switch |
| 1.8 WebSocket channels | Built: `orders`, `ticker`, `candles`, `lifecycle`, plus `exchange` |
| 1.9 Settlement history | Built |
| 2.1 Dead man's switch | Built, in the order router, plus cancel-on-disconnect |
| 2.2 Per-key caps | Built, enforced in gateway and router |
| 2.5 Close position | Built |
| 2.6 Order expiry (GTD) | Built |
| 2.8 Activity feed | Built |
| 2.11 Several order books in one call | Built |
| Fees | Taker fee (0% now), reserved in the order hold, charged on the side traded, zero fees journalled |
| Maker incentive | Built: daily payout job, CLI, optional autopay, history endpoint |
| Rate limit on batches | One unit per order |
| 2.3, 2.4, 2.7, 2.9, 2.10, rate-limit headers, Tier 3 | Not built (see §9) |

New surface: 20 REST routes, 5 WebSocket channels and 1 WebSocket operation, 4 background
jobs, 2 operator commands, 5 migrations (`000022`–`000026`).

---

## 2. Decisions taken by the SarvaEX team

These came from SarvaEX, not from implementation choices, and everything else follows them.

| Date | Decision |
|---|---|
| 10 Nov 2026 | **Taker fee**: a flat percentage, **0% at launch**, raised later by changing one number in the code (e.g. to 0.50%). |
| 10 Nov 2026 | **Makers** pay no fee and receive a **percentage of their volume as an incentive**. |
| 10 Nov 2026 | **Trigger orders** (stop, take-profit) are built for **futures only**. |
| 10 Nov 2026 | **Per-key caps** are enforced in **both** `gw-rest` and `order-router`. |
| 10 Nov 2026 | **Zero fees are recorded**; recording them in a journal rather than as zero ledger entries was accepted. |
| 10 Nov 2026 | **A trader pays the fee on the price of the side they trade** (buying NO at 49¢ is charged on 49¢). |
| 10 Nov 2026 | **Amend by cancel-and-replace must keep the order's expiry time and self-trade setting.** |
| 10 Nov 2026 | **Exchange status must actually stop trading** (open / cancel-only / closed, maintenance windows). |
| 10 Nov 2026 | **Dead man's switch must work even when the gateway is down.** |
| 10 Nov 2026 | **A batch costs one rate-limit unit per order.** |
| 10 Nov 2026 | **Maker incentive is paid once per day after the day ends** (not per trade). |
| 10 Nov 2026 | **Index builds follow the existing convention**: `CREATE INDEX CONCURRENTLY` on live tables, as in `000019`/`000020`, without an extra cleanup step. |

---

## 3. Code map

### 3.1 Files

| Path | What it holds |
|---|---|
| `services/crates/sarvex-domain/src/fees.rs` | Fee schedule (three constants), fee basis per side, reserve, hold/cash split, ledger account names |
| `services/crates/sarvex-domain/src/guards.rs` | Per-API-key caps: `KeyLimits` and the one rule `check_order` |
| `services/crates/sarvex-domain/src/exchange.rs` | Exchange mode (`OPEN`, `CANCEL_ONLY`, `CLOSED`) and the one rule `check` |
| `services/crates/sarvex-auth/src/lib.rs` | `Principal` and the key cache carry `key_id` and `limits_json` |
| `proto/sarvex/v1/order.proto` | `SubmitOrderRequest` gains `api_key_id = 14`, `key_limits_json = 15` |
| `services/gw-rest/src/main.rs` | `execute_order()` (the order core, shared by every route that places orders), key guard, exchange gate, limits on key creation, routes, `503` mapping of router refusals |
| `services/gw-rest/src/expansion.rs` | Every new REST handler |
| `services/gw-rest/src/rate_limit.rs` | `RateCharge`: per-order charging for batches |
| `services/gw-ws/src/channels.rs` | Channels `orders`, `lifecycle`, `ticker`, `candles`, `exchange`; cancel-on-disconnect trigger |
| `services/gw-ws/src/main.rs` | Dispatch to `channels.rs`, Postgres listener, `interval` and `enabled` on commands, `cancel_on_disconnect` operation |
| `services/order-router/src/main.rs` | Key guard (authority), exchange gate (authority), fee estimate on fills, fee reserve in holds, expiry sweeper, CLI entry points |
| `services/order-router/src/posting.rs` | `settle_fill_fees`: fee per side, journal, commit from hold, cash fallback |
| `services/order-router/src/exchange_ctl.rs` | Exchange-mode watcher and operator CLI; dead man's switch sweeper |
| `services/order-router/src/incentives.rs` | Maker incentive job, CLI and autopay |
| `services/order-router/src/fee_it.rs` | Integration tests: fees and incentives against a real ledger (ignored by default) |
| `services/order-router/src/exchange_it.rs` | Integration test: exchange mode against a running router (ignored by default) |
| `docs/asyncapi/sarvaex-ws.yaml`, `frontend/src/ws/spec.generated.json` | WebSocket contract and the playground spec generated from it |
| `frontend/scripts/mock-ws-gateway.mjs` | Dev mock emitting sample frames for every channel |

About 3 800 lines of new Rust, plus changes to existing files.

### 3.2 Migrations

| Migration | Adds | Notes |
|---|---|---|
| `000022_api_expansion` | `auth.api_keys.limits` (JSONB); `orders.key_daily_usage`; `gateway.cancel_after`; `gateway.exchange_status`; index `orders.fills(ticker, created_at)` | Index built `CONCURRENTLY` |
| `000023_ws_events` | NOTIFY triggers on `orders.orders` and `refdata.contracts`; indexes for the expiry sweep and the activity feed | Four indexes on live tables, `CONCURRENTLY` |
| `000024_trading_fees` | Ledger account `REVENUE:TRADING_FEES` (type REVENUE); table `orders.fill_fees` | |
| `000025_maker_incentives` | Ledger account `EXPENSE:MAKER_INCENTIVES` (type EXPENSE); table `orders.maker_incentives` | |
| `000026_exchange_controls` | Moves `cancel_after` and `exchange_status` to the `orders` schema; `mode`, `maintenance_mode`, `updated_by`; view `orders.exchange_status_now`; `cancel_after.source` and zero-second rows | Drops the old `trading_active` flag after copying it into `mode` |

### 3.3 REST routes

| Route | Auth | Purpose |
|---|---|---|
| `GET /v1/time` | none | Server time |
| `GET /v1/exchange/status` | none | Mode in force, maintenance window, what is allowed |
| `GET /v1/exchange/schedule` | none | Status plus contracts closing in the next 7 days |
| `GET /v1/fees` | none | Fee schedule and an example |
| `GET /v1/account/fees` | `account:read` | 30-day maker/taker contracts and fees paid |
| `GET /v1/account/incentives` | `account:read` | Daily maker incentives |
| `GET /v1/account/settlements` | `account:read` | Settlement payouts |
| `GET /v1/account/activity` | `account:read` | One feed of fills, orders, settlements, cash |
| `GET`, `POST /v1/account/cancel-after` | `trading:write` to arm | Dead man's switch |
| `PATCH /v1/account/api-keys/{key_id}/limits` | session or key | Change a key's caps |
| `POST /v1/orders/batch` | `trading:write` | 1–20 orders |
| `POST /v1/orders/cancel-batch` | `trading:write` | 1–50 cancels |
| `POST /v1/orders/cancel-all` | `trading:write` | Cancel every working order (optionally one ticker) |
| `POST /v1/orders/{id}/amend` | `trading:write` | Change price and/or size |
| `POST /v1/positions/{ticker}/close` | `trading:write` | Close a position with one reduce-only order |
| `GET /v1/orderbooks` | none | Up to 20 books |
| `GET /v1/markets/stats` | none | Statistics for many markets |
| `GET /v1/markets/{t}/stats` | none | Statistics, best bid/ask, open interest |
| `GET /v1/markets/{t}/trades` | none | Public trades by time |
| `GET /v1/markets/{t}/candles` | none | OHLCV candles |

`POST /v1/account/api-keys` also accepts `limits`.

### 3.4 WebSocket

| Channel / operation | Auth | Sends |
|---|---|---|
| `orders` | yes | `order_update` on every change to the user's orders |
| `lifecycle` | no | `market_lifecycle` on every contract state change |
| `ticker` | no | `ticker` (last price, rolling 24 h) on every trade |
| `candles` | no | `candle` after every trade; finished candle re-sent with `closed: true` |
| `exchange` | no | `exchange_status` at once, then on every change |
| op `cancel_on_disconnect` | yes | `{type: cancel_on_disconnect, enabled}`; arms or disarms |

### 3.5 Background jobs and commands

| Where | Job | Interval |
|---|---|---|
| `order-router` | Exchange-mode watcher (reload, announce changes) | 1 s |
| `order-router` | Dead man's switch sweeper | 1 s |
| `order-router` | Order expiry sweeper | 1 s, 200 orders per pass |
| `order-router` | Maker incentive autopay (only with `MAKER_INCENTIVE_AUTOPAY=true`) | 10 min |
| `gw-ws` | Postgres listener (`order_events`, `market_lifecycle`, `exchange_status`) | continuous |

Operator commands, run where `order-router` runs:

```text
order-router exchange-mode show|open|cancel-only|closed [--message TEXT] [--by NAME]
order-router exchange-mode maintenance --from RFC3339 --to RFC3339 [--during cancel-only|closed] [--message TEXT]
order-router exchange-mode clear-maintenance
order-router pay-maker-incentives [YYYY-MM-DD|yesterday] [--apply] [--force]
```

### 3.6 Configuration

| Name | Where | Default | Meaning |
|---|---|---|---|
| `TAKER_FEE_BPS` | constant in `fees.rs`, env override | 0 | Taker fee; clamped to 0–1000 |
| `MAKER_FEE_BPS` | same | 0 | Maker fee (not used; see §5.1) |
| `MAKER_INCENTIVE_BPS` | same | 0 | Maker incentive |
| `MAKER_INCENTIVE_AUTOPAY` | env on `order-router` | off | Pay yesterday automatically |
| `RATE_LIMIT_PER_MIN` / `RATE_LIMIT_WRITE_PER_MIN` | env on `gw-rest` | 1200 / 240 | Existing limits; batches now charged per order |
| `WS_MAX_SUBSCRIPTIONS` | env on `gw-ws` | 50 | Per connection |

### 3.7 Ledger accounts, tables and keys

| Item | Purpose |
|---|---|
| `REVENUE:TRADING_FEES` | Credited with every non-zero fee (reason `FILL_FEE`) |
| `EXPENSE:MAKER_INCENTIVES` | Debited with every maker incentive (reason `MAKER_INCENTIVE`) |
| `orders.fill_fees` | One row per fill leg: basis, bps, fee, from hold, from cash, executed |
| `orders.maker_incentives` | One row per maker per UTC day: notional, fills, bps, incentive, paid |
| `orders.key_daily_usage` | Notional submitted per API key per UTC day |
| `orders.cancel_after` | Dead man's switch, one row per user |
| `orders.exchange_status`, view `orders.exchange_status_now` | Exchange mode |
| Ledger idempotency keys | `fill:{id}:{party}:fee`, `fill:{id}:{party}:fee-cash`, `maker-incentive:{date}:{user}` |

### 3.8 New error and reject codes

| Code | Where | Meaning |
|---|---|---|
| `KEY_LIMIT_EXCEEDED` | REST `403` (with `limit`), router `reject_code` | A per-key cap was hit |
| `EXCHANGE_CANCEL_ONLY`, `EXCHANGE_CLOSED` | REST `503`, router `Unavailable` | The exchange mode does not allow this |
| `RATE_LIMITED` | REST `429` | Includes a batch that does not fit |
| `REPLACEMENT_FAILED`, `COUNT_BELOW_FILLED`, `ORDER_EXPIRING` | amend | See §5.4 |
| `NO_POSITION` | close position | Nothing to close |
| `NOT_FOUND`, `BOOK_UNAVAILABLE` | `/v1/orderbooks` per ticker | |
| `INVALID_INTERVAL`, `EVENTS_DROPPED`, `NOT_SUBSCRIBED`, `SUBSCRIPTION_LIMIT` | WebSocket | |

---

## 4. Design decisions and the alternatives considered

Each entry: what was chosen, why, the other options, and what the choice costs.

### Fees and incentives

#### D1. One fee schedule, defined as constants in code

**Chosen.** `TAKER_FEE_BPS`, `MAKER_FEE_BPS`, `MAKER_INCENTIVE_BPS` in
`sarvex-domain/src/fees.rs`, each overridable by an environment variable of the same name,
clamped to 0–1000 bps.

**Why.** The requirement was "change one number in the code". Constants make the rate part
of a reviewed, versioned deploy; the env override is for an emergency.

**Alternatives.** A database table (change without deploying, per-market or per-tier rates
later, but a mistyped row reprices everyone instantly with no review); computing fees in the
C++ engine (a rate change would need an engine build and restart); volume tiers (not needed
for a flat fee).

**Costs.** A rate change is a redeploy of `order-router` and `gw-rest`. ⚠️ An env override
must be set on both, or `GET /v1/fees` shows a rate different from the one charged.

#### D2. Fee basis: the price of the side you trade

**Chosen.** Each leg of a fill is charged on what that leg trades.

| The trader… | Charged on |
|---|---|
| buys YES at 51¢ | 51¢ per contract |
| buys NO at 49¢ (booked as a sale of YES at 51¢ that opens) | 49¢ |
| sells YES they hold at 55¢ | 55¢ |
| sells NO they hold at 45¢ (booked as a purchase of YES at 55¢ that closes) | 45¢ |

Binary: what the leg pays to open plus what it receives to close
(`fees::binary_leg_basis_micro`). Futures: `price × tick_value × count`.
Fee = basis × bps / 10 000, **rounded up** to the micro.

**Why.** The gateway books every NO order on the YES book, so the first version charged a NO
buyer on 51¢. SarvaEX decided a trader should pay on the price of the side they chose. The
two legs of a fill now always add up to the 1 USDC payout.

**How it is computed.** The router cannot tell "buy NO at 49" from "sell YES at 51" from the
order alone; what differs is whether the leg opens or closes. Posting already works out that
split per leg (`orders.fill_postings`), so `settle_fill_fees` computes the fee from it and
writes it back onto `orders.fills`. The figure in the order response is an estimate made when
the fill is stored, from the order's own closing reservation.

**Alternatives.**
- *The YES-book price for everyone* (first version) — simple, wrong for NO traders.
- *Carry the typed side through to the router* (new proto field and order column) — two
  economically identical orders could be charged differently depending on how they were typed.
- *Kalshi-style `price × (1 − price)`* — same for both sides, highest near 50¢; harder to explain.
- *Fixed fee per contract.*
- *Round to nearest or down* — rounding up means the exchange never under-collects.

**Costs.** A fill's fee is final at posting, normally well under a second after the trade.

#### D3. The router stamps the fee; the engine's fee fields are ignored

**Chosen.** `order-router` writes the fee estimate onto each fill when it stores it, and the
final fee at posting. `me-core` keeps writing 0.

**Alternatives.** Compute at posting only (the order response would show 0); compute in the
gateway (it never sees the maker side of a fill).

#### D4. The fee is reserved in the order's hold and taken from it

**Chosen.** When the router places an order's hold it adds a fee reserve: for a binary order
the fee on the opening cost the hold covers, for a futures order the fee on the worst
notional it could trade (a short at the contract's maximum price). On a fill the fee is
committed from the hold when the hold has room, otherwise taken from cash. Unused reserve is
released with the order's remainder.

**Why.** Cash may never go negative. Without a reserve, a user who put their whole balance
into one order could not pay the fee and the fill's posting would retry forever.

**Alternatives.** Cash only (first version; fails for all-in orders); charge the whole fee at
order entry (refunds on cancel and on maker fills); take the fee out of closing proceeds or
settlement (opening fills still need funding); make `risk-svc` size the hold including the
fee (cleaner ownership, a third service to change).

**Costs.** Holds are slightly larger once the fee is above 0. At 0 bps the reserve is 0.

#### D5. Zero fees are recorded in a journal, not as zero ledger entries

**Chosen.** `orders.fill_fees` has one row per fill leg, zero included. Only non-zero fees
are posted to the double-entry ledger.

**Why.** `ledger.entries` requires `amount_micro_usdc > 0` and `ledger-svc` rejects
non-positive amounts. That invariant keeps the money records free of empty lines.

**Alternatives.** Relax the ledger to allow zero entries (a literal zero in the money book,
at the cost of weakening a core rule); record nothing while the fee is 0 (loses the history).

**Costs.** Fee history lives in the journal (complete) and the ledger (non-zero only).
Reports should read the journal.

#### D6. Ledger accounts are created by migration, with explicit types

**Chosen.** `REVENUE:TRADING_FEES` and `EXPENSE:MAKER_INCENTIVES` are inserted by migrations,
following the existing `REVENUE:SETTLEMENT_ROUNDING`.

**Why.** `ledger-svc` creates an unknown hold-commit destination as a `LIABILITY` account,
which would give a fee account the wrong type for ever.

**Alternative.** Teach `ledger-svc` to infer the type from the code prefix.

#### D7. Maker incentive: a daily batch, paid after the day ends

**Chosen.** Once a UTC day is complete, sum each maker's notional for that day from the fee
journal, store the amount in `orders.maker_incentives`, and pay one ledger transaction per
maker from `EXPENSE:MAKER_INCENTIVES`. Incentive = notional × bps / 10 000, **rounded down**.

**Why.** One entry per maker per day keeps the ledger small and the programme's cost in one
account. Storing the amount first makes a double payment impossible. A day can be reviewed
before it is paid.

**Alternatives and trade-offs.**

| | Per trade, instantly | After the day (chosen) |
|---|---|---|
| Maker sees the reward | immediately | next day |
| Missed late trades | impossible | only if an early run is forced |
| Ledger entries | one more per trade | one per maker per day |
| Correcting a mistake or abuse | hard; money is out | easy; review before paying |
| Rate changes | from the next trade | from the next day |

Also considered: weekly or monthly payout; paying from the fee revenue account (nets income
and cost, hides both); summing from `orders.fills` directly (would include pre-deployment
fills, needs contract joins).

**Costs.** Incentives only count fills posted after deployment. A day's amounts are frozen at
its first payout (§5.2).

### Access control

#### D8. Per-key caps: one rule, enforced in the gateway and in the router

**Chosen.** `sarvex_domain::guards::check_order` runs in `gw-rest` (fast `403`) and again in
`order-router` (authority, `reject_code: KEY_LIMIT_EXCEEDED`). The caps travel inside
`SubmitOrderRequest`; the router does no database lookup.

**Why.** A cap that an internal path can route around is not a cap. One shared function keeps
the two checks identical.

**Alternatives.** Gateway only (internal callers unbounded); router looks the key up per
order (~1 ms and a dependency on the auth schema); signed limits (protection against a
compromised internal caller, not needed while the router trusts its network).

**Costs.** Two additive proto fields; a few in-memory comparisons per order.

#### D9. What "notional" means for a key cap

**Chosen.** The amount at risk, as the hold is sized: a buy is `price × count`, a binary sell
`(100 − price) × count`, futures `price × tick value × count`; market orders at the
gateway's protection price.

**Alternative.** Plain `price × count` — a sell at 5¢, which risks 95¢, would look tiny.

**Note.** This is deliberately not the fee basis (D2): caps bound risk, fees price the trade.

#### D10. IP allow-list reads the proxy header

**Chosen.** `X-Forwarded-For` (first hop), then `X-Real-IP`; a key with an allow-list is
refused when no address is known.

**Alternative.** The socket peer address — correct only when the gateway is exposed directly.

**Costs.** Spoofable if the gateway is reachable without the proxy (§5.3).

### Trading

#### D11. Amend: in place when possible, otherwise cancel and replace

**Chosen.** Call the router's `AmendOrder`. If it answers `HOLD_RECONCILIATION_REQUIRED` or
`AMEND_NOT_SUPPORTED`, and the caller did not send `allow_cancel_replace: false`, cancel the
order and submit the remainder as a new order that keeps the original's side, action, time
in force, `post_only`, `reduce_only`, self-trade setting and `expires_at`.

**Why.** The router refuses any amend that changes the hold, so a pass-through would reject
almost every real request.

**Alternatives.** Expose the router's amend as is (honest, nearly useless); implement hold
reconciliation in the router so price changes stay in place and keep queue priority on
size-down (the right long-term answer; changes money logic in the hot path).

**Costs.** Priority lost and a short window with no order (§5.4).

#### D12. Batches run in sequence and are not atomic

**Chosen.** Up to 20 orders through the same path as single orders, each with idempotency key
`<key>:<index>`; the whole response is stored under the batch key.

**Alternatives.** All-or-nothing (needs an engine-level rollback); parallel submission (order
of arrival at the engine undefined).

#### D13. A batch costs one rate-limit unit per order

**Chosen.** The limiter charges 1 for the request and gives the route a handle;
`orders/batch` and `orders/cancel-batch` charge the other `N − 1` before doing anything. A
batch that does not fit is refused whole and consumes nothing more.

**Why.** The write limit caps order flow; counting a batch as one let a client send 4 800
orders a minute against a limit of 240.

**Alternatives.** One unit per batch (first version); a discounted weight to reward batching
(Hyperliquid's approach); a separate limit for batch routes.

**Costs.** Twelve full batches a minute at the default limit. `cancel-all` still costs one.

#### D14. Order expiry is a one-second sweep in the router

**Chosen.** Select resting orders past `expires_at`, cancel each in the engine, mark it
`EXPIRED` under a status guard, release the hold.

**Alternatives.** Native good-till-date in the engine (exact; a C++ change); one timer per
order (thousands of timers, lost on restart).

#### D15. Dead man's switch lives in the order router, with two triggers

**Chosen.** `orders.cancel_after` holds one deadline per user. The gateway only writes it;
`order-router` sweeps it every second, cancels the user's working orders itself, and deletes
the row only when nothing is left working. Rows are taken with `FOR UPDATE SKIP LOCKED`.
Cancel-on-disconnect is a WebSocket operation: when an armed connection closes, `gw-ws`
writes an already-due row and the same sweeper acts on it.

**Why.** The first version ran in the gateway, so it failed exactly when needed. The router
can still reach the engine when the edge is down, and it already runs the expiry sweeper.
Keeping the row until every cancel succeeds turns an engine outage into a delay, not a loss.

**Alternatives.** In the gateway (first version); in the matching engine (fires with the
router down; a C++ change and no notion of users); in-memory timers (lost on restart);
chain-enforced like Hyperliquid (not available to a central stack).

**Costs.** If the router is down the switch waits for it. One switch per user, covering all
markets and all of that user's orders.

#### D16. Exchange mode is a real switch, enforced twice

**Chosen.** `orders.exchange_status` holds `mode` and an optional maintenance window with its
own mode; `orders.exchange_status_now` is the mode in force. One rule
(`sarvex_domain::exchange`). `gw-rest` checks first (cached 1 s, `503` with a code and
`Retry-After` during maintenance); `order-router` checks as the authority (in memory,
reloaded every second) and announces changes with `NOTIFY exchange_status`. Operators use
`order-router exchange-mode …`.

| Mode | New orders, amends | Cancels |
|---|---|---|
| `OPEN` | yes | yes |
| `CANCEL_ONLY` | no | yes |
| `CLOSED` | no | no |

**Why.** The first version was informational. A halt has to hold on every path, and
cancel-only is what an operator wants in an incident: nobody adds risk, everybody can get out.

**Alternatives.** Informational only (first version); gateway only (internal callers keep
trading); stopping the engine or router (no cancel-only, clients see timeouts); per-market
halts only (exist already as contract state `HALTED`); an admin REST endpoint (needs an admin
role model the gateway lacks); purging the book on halt (we keep resting orders so reopening
restores the market).

**Costs.** Up to about two seconds for a change to reach every gateway. `CLOSED` blocks user
cancels too.

#### D17. Additive API in its own module; the order core is shared

**Chosen.** New handlers in `gw-rest/src/expansion.rs`. The body of `POST /v1/orders` was
extracted into `execute_order()` so single orders, batches, amend replacements and position
closes run identical validation, key guard, exchange gate and router call.

**Alternative.** Copy the order logic into each new route — four copies to keep in step.

### Market data and history

#### D18. Candles and statistics are computed from the fills table on read

**Chosen.** SQL aggregation over `orders.fills` (`date_bin`), bounded by time and limit,
backed by the `(ticker, created_at)` index.

**Alternatives.** A rollup table in `marketdata-svc` (the planned next step); materialised
views; TimescaleDB continuous aggregates.

**Costs.** Reads slow down as `orders.fills` grows.

#### D19. The gateway reads other services' tables directly for history

**Chosen.** Read-only SQL from `gw-rest` against `orders.*`, `settlement.*`, `ledger.*` and
`refdata.contracts`.

**Alternative.** A `List…` RPC in each owning service — cleaner boundaries, more code, slower.

**Costs.** ⚠️ Schema changes in those tables must check `gw-rest/src/expansion.rs` and
`gw-ws/src/channels.rs`.

#### D20. Activity feed: merge four sources, each capped

**Chosen.** One SQL statement reads fills, order updates, settlement payouts and cash entries,
each newest-first with the same window and `LIMIT`, then merges and limits again. Paging by
`next_to`.

**Alternatives.** A materialised activity table (fast, needs writers everywhere); per-type
endpoints only (clients merge themselves).

**Costs.** Paging by timestamp can skip ties (§5.8). Order items are latest state, not history.

### Real-time

#### D21. `orders`, `lifecycle` and `exchange` channels use Postgres LISTEN/NOTIFY

**Chosen.** Triggers on `orders.orders` and `refdata.contracts` call `pg_notify`; the router
notifies exchange-mode changes. `gw-ws` holds one listener and fans out over an in-process
broadcast channel (4 096 events).

**Why.** Orders are written by submit, cancel, fills, the pending-order reconciler, the expiry
sweeper and the dead man's switch; contracts are closed by SQL and cron. A trigger covers
every writer with one definition.

**Alternatives.** Publish from `order-router` to NATS (no database cost, durable with
JetStream, but every code path must remember to publish and SQL changes are invisible); an
outbox table and publisher (durable, more parts); polling.

**Costs.** NOTIFY is not durable and adds a small cost to every order write (§5.9).

#### D22. `ticker` and `candles` are computed inside `gw-ws`

**Chosen.** Subscribe to NATS `md.trade.*`, keep statistics and the live candle in memory,
seed from SQL.

**Alternative.** `marketdata-svc` publishes finished ticker and candle subjects, one source
for REST and WebSocket (planned with the rollup table).

**Costs.** Indicative only; each gateway computes its own copy.

### Database

#### D23. Index builds follow the repo's convention

**Chosen.** Indexes on live tables (`orders.fills`, `orders.orders`) use
`CREATE INDEX CONCURRENTLY IF NOT EXISTS`, as `000019` and `000020` already do; indexes on
tables created in the same migration use a plain build, as elsewhere in the repo. No extra
cleanup step.

**Trade-offs considered.**

| | Online build (chosen) | Plain build in a maintenance window |
|---|---|---|
| Trading during the build | continues | paused |
| Build time | two to three times longer | fastest |
| Interrupted build | leaves an invalid index that `IF NOT EXISTS` will not rebuild | nothing left behind |
| Coordination | none | schedule and announce |

Also considered: online build plus a step that drops an invalid index before rebuilding
(declined to stay identical to the existing migrations).

**Costs.** See the check in §6.4.

---

## 5. Edge cases and warnings, feature by feature

### 5.1 Fees

- At 0 bps nothing is reserved or posted; each fill leg gets a zero row in `orders.fill_fees`.
- Each side pays on its own side's price; the maker incentive uses the same basis.
- A fill that both closes and opens (selling 10 while holding 4) is charged on each part at
  its own price.
- The order response shows the fill-time estimate; the charged fee is written to
  `orders.fills` and `orders.fill_fees` at posting. They differ only if another fill of the
  same user changed the open/close split in between.
- ⚠️ **The fee is computed at posting with the rate in force then.** A fill stored just before
  a rate change and posted after it is charged at the new rate.
- ⚠️ **Resting orders keep the reserve sized at the old rate.** After a raise, any shortfall on
  a later fill is taken from cash.
- ⚠️ With a fee above 0, an order that used the user's whole balance may be refused with
  `HOLD_FAILED`, because the hold now includes the reserve.
- ⚠️ **Futures sells reserve the fee on the contract's maximum price**; the unused part comes
  back when the order ends.
- ⚠️ **Margined (portfolio-margin) orders have no hold**; their fee comes from cash, and if the
  cash is not there the posting retries until it is. Run the full-stack `e2e_it` with the fee
  on before charging on margined events.
- Closing orders place no hold; their fee comes from cash, which by then includes the proceeds.
- A margined fill has no open/close split and is charged as opening.
- A self-trade inside one order records only the taker leg.
- ⚠️ `MAKER_FEE_BPS` is handled by the charging code but **not by the reserve**. Do not set a
  maker fee without extending the reserve.
- Retrying a posting is safe: the hold/cash split is stored before money moves and the two
  ledger calls have separate idempotency keys.
- Fills posted before deployment have no journal rows.

### 5.2 Maker incentives

- ⚠️ **`--force` on an unfinished day freezes it.** The first `--apply` stores each maker's
  amount; fills of that day posted later are never added. Use `--force` only when the day is
  known to be complete.
- ⚠️ **A day paid at 0 bps stays at 0.** Raising the rate does not pay earlier days.
- ⚠️ **Autopay only pays yesterday.** After more than a day of router downtime, pay missed
  dates by hand.
- The day is UTC, by the fill's `created_at`.
- Self-trades earn nothing (one order: no maker leg; two orders: excluded).
- Takers earn nothing.
- A maker with no cash account cannot be paid: reported as failed, left unpaid, retried by the
  next run; others are still paid; the CLI exits non-zero.
- With several routers on autopay each runs the job; payment still happens once.
- Rounded down: under 500 micro of notional at 20 bps earns 0 (recorded as a zero row).
- No budget cap; watch `EXPENSE:MAKER_INCENTIVES`.
- Wash trading between two accounts of one person is not detected.

### 5.3 Per-key caps

- ⚠️ **`read_only` blocks cancels too** (every `trading:write` route).
- ⚠️ **The IP allow-list trusts `X-Forwarded-For`.** Keep the gateway behind the proxy and have
  the proxy overwrite that header. Exact match only, no CIDR ranges.
- ⚠️ **Caps apply to API keys only**, not to browser sessions or internal callers.
- The daily cap counts notional **submitted**, including orders later cancelled or rejected.
  Resets at 00:00 UTC. Tracked only for keys that have a daily cap.
- The gateway's daily check is best-effort; the router's holds under concurrency.
- ⚠️ **Limits are cached in each `gw-rest` instance.** A `PATCH` updates the instance that
  handled it; other replicas keep the old limits (and do not know new keys) until restart.
- Unknown fields in `limits` are rejected; a key with unreadable limits is refused entirely.
- A restricted key can only create or patch keys at least as restricted.
- Batch, amend replacements and position closes are all checked, through `execute_order`.
- Gateway and router can be deployed in either order; the second layer starts once both are new.

### 5.4 Amend

- ⚠️ **Cancel-and-replace loses queue priority and returns a new `order_id`.**
- ⚠️ **If the replacement is refused the user has no order**; the response says
  `REPLACEMENT_FAILED`. Send `allow_cancel_replace: false` to forbid this path.
- The replacement keeps side, action, time in force, `post_only`, `reduce_only`, self-trade
  setting and the same `expires_at`.
- An order at or within one second of its expiry is not cancelled for a replacement; the amend
  is refused with `ORDER_EXPIRING`.
- For a partly filled order the replacement's size is `new count − filled`; a count at or
  below the filled quantity is refused (`COUNT_BELOW_FILLED`).
- The replacement's `client_order_id` is `amend-<Idempotency-Key>`.
- Between cancel and replacement there is no resting order.
- Amend is refused outside `OPEN`, and a replacement is subject to key caps.

### 5.5 Batch, cancel-batch, cancel-all, close position

- A batch costs one rate-limit unit per order, and `cancel-batch` one per id; a batch that does
  not fit is refused whole with `429`. `cancel-all` costs one. Exempt internal callers pay nothing.
- A batch is not atomic; read `results`.
- Replaying a batch with the same `Idempotency-Key` returns the stored result.
- ⚠️ **`cancel-all` with a reused `Idempotency-Key` cancels nothing new.**
- `cancel-all` lists then cancels; an order placed meanwhile can be missed.
- `close` reads the position from `position-svc`, which lags fills slightly; `reduce_only`
  prevents flipping the position.
- A market close fails with `MARKET_NOT_AVAILABLE` on an empty book and may fill partly.
- Body limit 256 KB.

### 5.6 Dead man's switch and cancel-on-disconnect

- Fired by `order-router`; works with the gateway down. ⚠️ With the router down nothing fires
  until it returns; the row is still there and fires then.
- If the engine is unreachable or a cancel fails, the row stays due and is retried every second.
- ⚠️ **Per user**, covering every working order on every market, including web-UI orders.
- Any order the user places pushes the deadline out (through the router, from any source);
  calling the endpoint again re-arms. Cancels and reads do not.
- Fires within about a second, in every exchange mode, then disarms. Maximum 3600 s; `0` disarms.
- ⚠️ **Cancel-on-disconnect fires on any close of that connection**, including a deliberate
  close and a gateway restart or deploy. Disarm first when closing on purpose. With two
  connections, the armed one decides.
- Cancel-on-disconnect replaces an armed timer: both use the user's single row.
- `PENDING` orders are not touched; they are not on the book yet.
- Cancels made by the switch carry an internal `x-sarvex-system` marker so they pass a `CLOSED`
  exchange. ⚠️ Any caller on the internal network could set it; the router trusts its network.

### 5.7 Exchange mode

- A change reaches routers within one second, gateways within about two. An order sent in that
  window can still be accepted.
- ⚠️ **`CLOSED` blocks user cancels.** Use `CANCEL_ONLY` in an incident.
- Resting orders stay on the book and can match again the moment the mode returns to `OPEN`.
- Expiry and the dead man's switch work in every mode.
- ⚠️ **A router that cannot read the mode keeps the last one it knew**; one started before
  migration `000026` assumes `OPEN`.
- A gateway reading an unrecognised mode treats it as `CLOSED` (the table's CHECK makes this
  practically impossible).
- A maintenance window applies between its times with nobody watching; it must lapse or be
  cleared. A window ending before it starts cannot be stored.
- `exchange-mode open` clears the operator message unless a new one is given.
- The mode is exchange-wide; use the contract state `HALTED` for one market.
- Every router replica announces a change; `exchange` subscribers may get duplicate frames.
- `/v1/exchange/schedule` still reports `24x7` trading hours.

### 5.8 Candles, statistics, trades, settlements, activity

- Candles are bucketed by the fill's stored time, not engine time; empty buckets are omitted;
  prices are YES-book ticks; `vwap` is truncated to a tick; at most 1000 per request.
- Statistics for a market that never traded are `null`. `GET /v1/markets/stats` without
  `tickers` covers at most 500 OPEN markets and has no book or open-interest fields.
- `/v1/account/settlements` is empty until contracts actually settle, which depends on the
  close-path fix in `refdata-svc`.
- Activity `order` items are each order's latest state, one per order.
- ⚠️ **Activity paging can skip items that share a timestamp** across a page boundary. Use a
  larger `limit` for reconciliation.
- With `ticker`, cash items are omitted; a self-fill appears once, as taker.
- These reads slow as the tables grow.

### 5.9 WebSocket channels

- ⚠️ **Migration `000023` must be applied or `orders` and `lifecycle` are silent**; `000026`
  for `exchange`.
- ⚠️ **NOTIFY is not durable.** Events during a `gw-ws` outage or listener reconnect are lost;
  reconcile with REST after reconnecting.
- ⚠️ **A slow client loses events** and receives `EVENTS_DROPPED` with a count.
- ⚠️ **Every order write sends a notification.** Fine at tens of orders a second; at thousands,
  move `orders` to NATS (D21).
- The order trigger skips bookkeeping-only updates; the user id is never sent to clients.
- Each `gw-ws` instance holds one database connection for listening.
- ⚠️ **A finished candle is announced only when the next trade arrives**; there is no timer.
- `candles` only cover trades seen while subscribed, plus the current bucket from SQL.
- `ticker` with `*` has no initial frame; statistics refresh every 60 s; REST is authoritative.
- A `candles` subscription counts once per ticker and interval against the 50 limit.

### 5.10 Order expiry

- Orders leave the book up to about a second after `expires_at` and can fill in that window.
- 200 orders per pass; a larger wave drains over several seconds.
- An order the engine will not cancel is retried after 30 s (in memory, per router).
- Only `OPEN` and `PARTIAL` orders are swept; `PENDING` is left to the reconciler.
- ⚠️ **The first start of the new router expires every resting order whose `expires_at` is
  already past** (before this change `expires_at` was never acted on).

---

## 6. Operating it

### 6.1 Change the fee or incentive

Edit `TAKER_FEE_BPS` or `MAKER_INCENTIVE_BPS` in `services/crates/sarvex-domain/src/fees.rs`
(50 = 0.50%) and redeploy `order-router` and `gw-rest`. Before raising the taker fee above 0
for the first time: run the full-stack `e2e_it` with the fee on, and decide how margined
events should pay (§5.1).

### 6.2 Halt and resume trading

```text
order-router exchange-mode cancel-only --message "investigating price feed" --by alice
order-router exchange-mode open
```

Planned maintenance:

```text
order-router exchange-mode maintenance --from 2026-11-15T02:00:00Z --to 2026-11-15T03:00:00Z --during cancel-only --message "weekly maintenance"
```

### 6.3 Pay maker incentives

```text
order-router pay-maker-incentives yesterday            # dry run
order-router pay-maker-incentives yesterday --apply
```

Or set `MAKER_INCENTIVE_AUTOPAY=true` on `order-router`. Pay missed days by date.

### 6.4 After each deployment

```sql
-- No invalid indexes left by an interrupted online build (drop and rerun if any).
SELECT indexrelid::regclass FROM pg_index WHERE NOT indisvalid;
-- Exchange mode in force.
SELECT effective_mode, in_maintenance, message FROM orders.exchange_status_now;
```

### 6.5 What to watch

`REVENUE:TRADING_FEES` and `EXPENSE:MAKER_INCENTIVES` balances; unpaid rows in
`orders.maker_incentives`; unexecuted rows in `orders.fill_fees`; rows in
`orders.cancel_after` that stay due (router logs "dead man's switch fired but some orders are
still working"); `EVENTS_DROPPED` in `gw-ws` logs.

---

## 7. Deployment, compatibility and rollback

**Order.** Migrations `000022`–`000026`, then `order-router`, `gw-rest`, `gw-ws`, then the
frontend. ⚠️ The new `gw-rest` and `gw-ws` need `000026` applied: the dead man's switch and
exchange tables move to the `orders` schema there.

**Compatibility.**
- The two proto fields are additive; old and new gateways and routers interoperate.
- `sarvex_auth::Principal` gained `key_id` and `limits_json`; `register_api_key` keeps its old
  signature.
- No existing REST response or WebSocket frame changed shape; lists of codes and operations grew.
- `GET /v1/exchange/status` gained fields; `trading_active` is still present.

**Production warnings.**
- ⚠️ First start of the new router expires orders already past `expires_at` (§5.10).
- `MAKER_INCENTIVE_AUTOPAY` is off unless set.
- Online index builds wait for open transactions on the table; a stuck session makes the
  migration wait, not fail.

**Rollback.** Every migration has a `.down.sql`, tested on Postgres 16 for `000022`, `000023`
and `000026`. Dropping `000023` silences the channels; `000024`/`000025` down keep the ledger
accounts because they may hold entries; `000026` down moves the tables back to `gateway` and
restores `trading_active`. An old router keeps releasing holds normally, including any fee
reserve.

---

## 8. What was verified, and how

| Area | Unit tests | Real Postgres 16 | Live services | Through matching engine |
|---|---|---|---|---|
| Fee maths, own-side basis, reserve, split | yes | — | — | — |
| Fee charging: hold, cash, journal, release, retry | — | yes | real `ledger-svc` at 50 and 0 bps: buy YES 51 → 25 500, sell YES 55 → 27 500, buy NO 49 → 24 500 micro per 10 | no |
| Maker incentive job and CLI | dates, totals | yes | real `ledger-svc` at 20 bps; real binary: dry run, apply, rerun, refuse today | no |
| Per-key caps | every rule | stored, loaded, patched | — | no |
| Amend helpers (expiry, self-trade carry-over) | yes | — | — | no |
| Batch rate limit | per-order, all-or-nothing | — | — | no |
| Exchange mode | rule, CLI, refusal | view, CHECKs, migration up/down/up | **live router over gRPC**: cancel-only, closed, window start and end, open; NOTIFY observed | no |
| Dead man's switch | — | every statement | **live router**: idle user and dropped connection fired; future timer untouched; blocked user kept and retried | engine cancel not exercised |
| Candles, stats, trades, schedule, settlements, activity | parsing, shapes | every query with test data | — | no |
| `orders`/`lifecycle` triggers | frames, filters | NOTIFY payloads observed | — | no |
| `ticker`/`candles` channels | roll-over, statistics | seed queries | — | no |
| Expiry sweeper | action logic | select and status guard | — | no |
| Migrations 000001–000026 | — | fresh database in `run.sh` order, zero failures; the five online indexes valid; down/up/rerun | — | — |

Unit tests: `sarvex-domain` 36, `gw-rest` 23, `gw-ws` 18, `order-router` 12 (plus 4 ignored
integration tests), frontend spec 7. `cargo check --workspace --tests` clean apart from one
warning that predates this work, in `risk-svc`.

**Not verified anywhere:** an order through the gateway, matched by the engine and charged a
fee end to end; WebSocket channels with live NATS traffic; the expiry sweeper and dead man's
switch cancelling inside the engine; the HTTP handlers under real requests (their SQL and pure
logic were tested, the request handling only compiled). Run the manual list in
`API_EXPANSION_PLAN.md` on docker compose before deploying.

---

## 9. Known gaps and what comes next

From the gap analysis, not built:

- 2.4 Futures trigger orders (designed in `API_EXPANSION_PLAN.md`, Phase C)
- 2.3 Self-service account limits
- 2.7 Portfolio analytics
- 2.9 Notifications
- 2.10 RFQ discovery
- `X-RateLimit-*` headers
- Tier 3: tags and search, calendar, market enrichment, leaderboard, webhooks

Known limitations of what was built:

- In-place amend with hold reconciliation in the router (D11).
- Rollup table for candles and statistics; `include=stats` on `GET /v1/markets` (D18).
- API-key cache reload across gateway replicas (§5.3).
- Fee reserve for margined orders; maker-fee reserve (§5.1).
- Durable delivery for `orders` events if order flow grows (D21).
- Settlement depends on the close-path fix in `refdata-svc` (`close_global_seq`), outside
  this work.
