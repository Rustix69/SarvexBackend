# API expansion: status

As of 12 Nov 2026. Design and decisions: `API_EXPANSION_PLAN.md`, `API_EXPANSION_DESIGN.md`,
`TRIGGER_ORDERS_DESIGN.md`.

Legend: **Live, tested**: running on production and exercised there (see `ops/api_smoke.py
--with-triggers`). **Deployed, not exercised**: running on production but its path has not been run
there. **Left**: not built.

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

## Phase D: agent safety and portfolio. None started.

Account limits (`GET/PUT /v1/account/limits`, tighten-only), portfolio endpoint (equity snapshots),
notifications (table and WebSocket channel), RFQ listing, `X-RateLimit-*` response headers.

## Phase E: discovery. None started.

Tags, server-side search, sort by 24h volume, calendar of resolutions, richer market detail,
leaderboard, webhooks.

## Supporting work: done

CLI 0.2.0 and 0.3.0 (released), SDK, MCP tools, OpenAPI 1.1.0, API docs page, CLI page, `API.md`,
agent guide, contract close sequence recorded for settlement, production smoke test.

## Decisions

| Item | Decision | Date |
|---|---|---|
| Opening a position with too little money answers HTTP 502 `INTERNAL` ("insufficient funds") instead of a clean rejection | **Not needed. Will not be fixed.** Clients should treat that 502 as "not enough funds". | 12 Nov 2026 |

## Known limits (accepted)

- The API-key cache in `gw-rest` is in memory: a second gateway copy would not see new or changed
  keys. Only matters if more than one gateway is run.
- Triggers fire only while a gateway is up, and catch up on restart.
