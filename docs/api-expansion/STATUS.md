# API expansion: status

As of 14 Nov 2026. Design and decisions: `API_EXPANSION_PLAN.md`, `API_EXPANSION_DESIGN.md`,
`TRIGGER_ORDERS_DESIGN.md`, `PHASE_D_DESIGN.md`.

Legend: **Live, tested**: running on production and exercised there (see `ops/api_smoke.py
--with-triggers`). **Deployed, not exercised**: running on production but its path has not been run
there. **Built, not deployed**: written, tested and committed, but not yet on production. **Left**:
not built.

## Phase A: fees, caps and trading endpoints

| Item | Status | Notes |
|---|---|---|
| Fee schedule (`/v1/fees`, `/v1/account/fees`) | Live, tested | Fees are 0%. Raising them is one number in `fees.rs`. |
| Fees actually charged (reserve, charge, journal) | Deployed, not exercised | Verified against a real ledger at 50 bps off production. Run the full-stack `e2e_it` with the fee on before going live. |
| Maker incentives (daily payout command) | Deployed, not exercised | At 0 bps there is nothing to pay. |
| Per-key limits (gateway and router) | Live, tested | Over the limit: `403 KEY_LIMIT_EXCEEDED`. |
| Batch orders, cancel-batch, cancel-all, close position | Live, tested | |
| Amend order | Works, always cancel-and-replace | A true in-place amend needs hold reconciliation in the order router (not built). |
| Dead man's switch (`cancel-after`) | Live, tested | Arm, read, disarm tested. The firing path was not exercised on production. |
| Market data: time, status, schedule, stats, trades, candles | Live | Candles are computed from fills on every read. |
| Account settlements and activity feed | Live | The activity feed's ledger query was fixed to use the account index. |

## Phase B: real-time and reads

| Item | Status | Notes |
|---|---|---|
| WebSocket `orders`, `lifecycle`, `ticker`, `candles`, `exchange` channels | Live | Seen on production: `orders`, `ticker`, `exchange`. |
| Several order books in one call | Live, tested | |
| Order expiry sweeper | Deployed, not exercised | |
| Candle and stats rollup service | Left | Only needed if reading from fills gets slow. |
| `include=stats` on the market list | Left | |
| Subscribe to several tickers in one WebSocket command | Left | |

## Exchange controls

| Item | Status | Notes |
|---|---|---|
| Exchange status endpoint and WebSocket channel | Live | |
| Exchange mode switching (`order-router exchange-mode`) | Deployed, not exercised | Briefly stops order entry; test in a quiet window. |
| `cancel_on_disconnect` WebSocket operation | Deployed, not exercised | |

## Phase C: trigger orders (futures)

| Item | Status | Notes |
|---|---|---|
| Stop-market, stop-limit, take-profit, take-profit-limit | Live, tested | A real stop fired into a fill on production. |
| List, get, cancel; cancel-all and dead man's switch include triggers | Live, tested | |
| WebSocket updates for triggers | Live, tested | |
| Attached take-profit/stop-loss on a parent order (OCO) | Left | Planned as v1.1. |
| Trigger engine inside the order router | Later | Triggers fire only while a gateway is running. |
| Mark-price triggers | Later | Triggers use the last trade price. |

## Phase D: agent safety and portfolio

Server side is **built and committed, not deployed**: branch `feat/phase-d`, commit `cc237bd`, local
only (not pushed). It builds, its unit tests pass, and its SQL was checked against Postgres 16
(tightening under a row lock with two concurrent requests, the trigger housekeeping that writes
notifications, the push payloads, list and mark-read, pruning). It has not run on production yet.
Design: `PHASE_D_DESIGN.md`.

| Item | Status | Notes |
|---|---|---|
| `X-RateLimit-Limit/Remaining/Reset/Bucket` response headers | Built, not deployed | Remaining is read after the handler, so batch charges count. |
| Account limits: `GET/PUT /v1/account/limits`, tighten-only | Built, not deployed | A request that would raise a limit is refused (`LIMIT_CANNOT_BE_RAISED`). The gateway locks the limits row and writes directly, because risk-svc's own update replaces everything and would race. |
| Portfolio: `GET /v1/account/portfolio` | Built, not deployed | Account block is the same function as `/v1/account/risk`. Current state only. |
| Notifications: list, mark read, WebSocket `notifications` channel | Built, not deployed | Written for triggers fired/rejected/expired/cancelled, dead man's switch, limits tightened, API key created/revoked. Pruned hourly. |
| RFQ listing: `GET /v1/rfqs` (new `ListRfqs` RPC) | Built, not deployed | Your own RFQs (created, or quoted by you). No public feed of open RFQs. |
| Equity snapshot history for the portfolio | Left | Needs a periodic job that records equity per active account. |
| Notifications for settlement payouts, deposits, margin warnings | Left | |
| Maker-facing feed of open RFQs | Left | A product decision: who counts as a maker, what is exposed. |
| Per-key rate limits (distinct from per-account) | Left | |

## Phase E: discovery. None started.

Tags, server-side search, sort by 24h volume, calendar of resolutions, richer market detail,
leaderboard, webhooks.

## Supporting work: done

CLI 0.2.0 and 0.3.0 (released), SDK, MCP tools, OpenAPI 1.1.0, API docs page, CLI page, `API.md`,
agent guide, contract close sequence recorded for settlement, production smoke test
(`ops/api_smoke.py`, with `--with-triggers` and `--with-phase-d`).

## Left to do (later)

Nothing here is started unless it says so. In the order I would do it.

### 1. Finish Phase D (server code is done; this is the rest)

1. **Deploy.** Apply migrations `000028_notifications` and `000029_rfq_listing` (additive and
   idempotent; apply the single files, never `run.sh`). Build `gw-rest`, `gw-ws`, `order-router`,
   `rfq-svc` (sync both `proto/` and `services/` to the box first: the proto changed). Roll in this
   order, one at a time with `roll2.sh`: `rfq-svc`, `order-router`, `gw-rest`, `gw-ws`.
2. **Verify on production:** `python3 -I ops/api_smoke.py --with-phase-d` (and `--with-triggers`
   once more to confirm the trigger engine still passes with its new notifications).
3. **Clients (CLI 0.4.0):** `account limits` (show, lower), `account portfolio`,
   `account notifications` (list, mark read), `rfq list`, `stream --notifications`; SDK methods; MCP
   tools (portfolio, limits, notifications); make the SDK use `X-RateLimit-Remaining/Reset` when
   backing off instead of guessing.
4. **Docs:** `API.md`, OpenAPI (generator script), API docs page entries, CLI page, agent guide
   (`SKILL.md`), AsyncAPI for the `notifications` channel (then regenerate the frontend WebSocket spec).
5. **Release** CLI 0.4.0 (tag only after approval), merge `feat/phase-d` to main, push.

### 2. Exercise the paths that are deployed but have not been run on production

- `order-router exchange-mode` (CANCEL_ONLY and back; briefly stops order entry, so pick a quiet moment).
- The order expiry sweeper (an order with `expires_at`).
- `cancel_on_disconnect` on the WebSocket.
- The dead man's switch actually **firing** (arm a short deadline and let it lapse).
- Fees at more than 0 bps: run the full-stack `e2e_it` with the fee on before turning it on.
- A maker incentive payout (`order-router pay-maker-incentives`) once the rate is above 0.

### 3. Trading features

- **True in-place amend** in the order router (hold reconciliation). Today every amend is cancel-and-replace.
- **Attached take-profit/stop-loss on a parent order (OCO)**: armed when the parent fills, sized to the
  filled quantity, each cancelling the other (trigger orders v1.1).
- Move the **trigger engine into the order router** so triggers fire even with every gateway down.
- Mark-price triggers (today: last trade price only).

### 4. Reads and market data

- Candle and statistics rollup service (only if reading from fills gets slow).
- `include=stats` on `GET /v1/markets`.
- Subscribe to several tickers in one WebSocket command.

### 5. Phase E: discovery

Tags, server-side search, sort by 24h volume, calendar of resolutions and data releases, richer market
detail, leaderboard, webhooks.

### 6. Housekeeping

- Delete the untracked local `todo/` folder (its contents live in `docs/api-expansion/`).
- Archive the old `Rustix69/SarvaexCLI` repository (the public CLI repo is `Quantinsider/SarvaexCLI`).
- Try the installers (`install.sh`, `install.ps1`) and the macOS and Windows binaries on real machines.
- Accepted limits worth revisiting if the setup changes: the in-memory API-key cache in `gw-rest`
  (matters only with more than one gateway), and triggers firing only while a gateway is up.

## Decisions

| Item | Decision | Date |
|---|---|---|
| Opening a position with too little money answers HTTP 502 `INTERNAL` ("insufficient funds") instead of a clean rejection | **Not needed. Will not be fixed.** Clients should treat that 502 as "not enough funds". | 12 Nov 2026 |

## Known limits (accepted)

- The API-key cache in `gw-rest` is in memory: a second gateway copy would not see new or changed
  keys. Only matters if more than one gateway is run.
- Triggers fire only while a gateway is up, and catch up on restart.
