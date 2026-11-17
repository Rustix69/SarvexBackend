# API expansion: status

As of 16 Nov 2026 (fixes of 16 Nov: `FIXES_2026-11-16.md`). Design and decisions: `API_EXPANSION_PLAN.md`, `API_EXPANSION_DESIGN.md`,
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
| Exchange mode switching (`order-router exchange-mode`) | Live, exercised 17 Nov | `CANCEL_ONLY` and back about 20 times during the halt test; orders were refused with `EXCHANGE_CANCEL_ONLY` and every reopen was confirmed. |
| `cancel_on_disconnect` WebSocket operation | Deployed, not exercised | |

## Phase C: trigger orders (futures)

| Item | Status | Notes |
|---|---|---|
| Stop-market, stop-limit, take-profit, take-profit-limit | Live, tested | A real stop fired into a fill on production. |
| List, get, cancel; cancel-all and dead man's switch include triggers | Live, tested | |
| WebSocket updates for triggers | Live, tested | |
| Attached take-profit/stop-loss on a parent order (OCO) | Left | Planned as v1.1. |
| Trigger engine inside the order router | Not planned for now (16 Nov) | Stays in `gw-rest`; a heartbeat (`/metrics`, health overview, `ops/check_trigger_engine.sh`) shows if it stalls. Revisit if orders can reach the router without the gateway. |
| Stops crossed during a halt | Live since 17 Nov (migration `000031`, `gw-rest`, `gw-ws`). Hold path not seen live | Held (`held_reason`) and fired when trading resumes, instead of rejected after 60 s. Normal firing re-verified live. A live capture of the hold was tried (`ops/trigger_halt_test.py`, 10 attempts x 3 runs) but the race window is under 130 ms, below the timing jitter, so it was not caught. The hold logic is covered by the SQL-level hold-cycle test in `FIXES_2026-11-16.md` and the `gw-rest` unit tests. |
| Mark-price triggers | Later | Triggers use the last trade price. |

## Phase D: agent safety and portfolio

**Live on production** since 15 Nov 2026 (migrations 000028 and 000029; `rfq-svc`, `order-router`,
`gw-rest`, `gw-ws` rolled). Verified with `python3 -I ops/api_smoke.py --with-phase-d`, and the
WebSocket channel was checked live (anonymous refused, owner receives, another user does not).
Design: `PHASE_D_DESIGN.md`.

| Item | Status | Notes |
|---|---|---|
| `X-RateLimit-Limit/Remaining/Reset/Bucket` response headers | Live, tested | Remaining is read after the handler, so batch charges count. The SDK remembers the last report per bucket and a 429 waits for the reset. |
| Account limits: `GET/PUT /v1/account/limits`, tighten-only | Live, tested | A request that would raise a limit is refused (`LIMIT_CANNOT_BE_RAISED`). The gateway locks the limits row and writes directly. |
| Portfolio: `GET /v1/account/portfolio` | Live, tested | Account block equals `/v1/account/risk`. Current state only. |
| Notifications: list, mark read, WebSocket `notifications` channel | Live, tested | Written for triggers fired/rejected/expired/cancelled, dead man's switch, limits tightened, API key created/revoked. Pruned hourly. |
| RFQ listing: `GET /v1/rfqs` | Live, tested | Your own RFQs (created, or quoted by you). No public feed of open RFQs. |
| Clients: CLI 0.4.0, SDK, six MCP tools, OpenAPI 1.2.0, docs pages | Built; release pending | See the CLI release note below. |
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

Nothing here is started unless it says so.

### 1. Admin panel: step 1 is live (15 Nov 2026), the rest is next

Planned in `ADMIN_PANEL_PLAN.md` (66 steps, 10 phases). **Done and on prod:** `admin-svc` (operator
sign-in with lockout, append-only audit log, dashboard overview), migration `000030_admin_panel`,
the `/admin` page in the main site, nginx `/admin/v1/` on api.sarvaex.com. One OWNER, `admin`;
operators are separate from trader accounts and sign with their own `ADMIN_JWT_SECRET`.
The first-owner password was set at a prompt by `ops/deploy_admin_svc.sh` and removed from the
environment afterwards; change it from the panel.

**Before any write power** (credit funds, settle, halt): add 2FA or an IP allow-list, and a second
owner for two-person approval. The rest of the plan (users, contracts, funds, settlement screens)
renumbers its migrations from **000032** (000031 is `trigger_hold`). Rollout scripts: `ops/deploy_admin_svc.sh`, `ops/add_admin_nginx.sh`.

### 1a. Finish the CLI 0.4.0 release

CLI 0.4.0 is committed in the monorepo and pushed to the public repo's `main`. Left: tag `v0.4.0`
there (publishes binaries; only after approval), confirm the release, then the website pages (already
written, they say "version 0.4.0 or newer") go live with the merge to main.

### 2. Exercise the paths that are deployed but have not been run on production

- ~~`order-router exchange-mode`~~ exercised 17 Nov (see the table above).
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
| Clients retrying that 502 | The SDK/CLI/MCP map it to `INSUFFICIENT_FUNDS` (exit 4) and never retry it; the trigger engine rejects at once. Gateway unchanged. | 16 Nov 2026 |
| Trigger engine location | Stays in `gw-rest`, with a heartbeat alert. | 16 Nov 2026 |

## Known limits (accepted)

- The API-key cache in `gw-rest` is in memory: a second gateway copy would not see new or changed
  keys. Only matters if more than one gateway is run.
- Triggers fire only while a gateway is up, and catch up on restart. Watch `sarvex_trigger_engine_last_pass_age_seconds`.
