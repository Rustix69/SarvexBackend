# Trigger orders for futures — design (Phase C)

Status: **built and deployed** (migration `000027`, gw-rest engine, CLI/SDK/MCP in CLI 0.3.0). Scope decision from the plan (10 Nov 2026):
**futures only** (`SCALAR` contracts, sides LONG/SHORT). Binary contracts answer
`400 TRIGGER_NOT_SUPPORTED`.

## What a user gets

| `order_type` | Meaning |
|---|---|
| `STOP_MARKET` | When the last trade price crosses `trigger_price_ticks` against the position, send a market order. |
| `STOP_LIMIT` | Same trigger, but send a limit order at `price_ticks`. |
| `TAKE_PROFIT` | Trigger on the favourable side, send a market order. |
| `TAKE_PROFIT_LIMIT` | Favourable trigger, limit order at `price_ticks`. |

A trigger order is placed with `POST /v1/orders` like any order (same body, plus
`trigger_price_ticks`). It reserves nothing and does not touch the book. The response is an
order with `status: TRIGGER_PENDING` and an id starting `trg_`. When it fires, a normal order is
submitted; the trigger records that order's id.

Direction rule (last trade price `L`, trigger `T`):

| Closing | STOP fires when | TAKE_PROFIT fires when |
|---|---|---|
| a long (SELL) | `L <= T` | `L >= T` |
| a short (BUY) | `L >= T` | `L <= T` |

`reduce_only` defaults to **true** for triggers (they protect a position), and a trigger that
would open or grow a position must say `reduce_only: false` explicitly.

## Decisions

**D1. The engine lives in `gw-rest`, not `order-router`.** The only function that turns an
order request into a safe submission (exchange gate, per-key caps, market protection price from
the live book, side normalisation, idempotency) is `execute_order`. A trigger fires by calling it
with the stored order and the stored key limits, so a fired trigger obeys exactly the rules a
hand-placed order does and nothing is duplicated.
*Cost:* triggers fire only while a gateway is running. If every gateway is down, users cannot
place orders either, and the engine catches up on start (D4). Moving it into the router later is
possible but needs the protection-price logic duplicated there.

**D2. Polling, not event hooks.** Every 500 ms the engine reads the last trade price of each
ticker that has PENDING triggers (`orders.fills`, newest `global_seq`, indexed) and evaluates the
rule. Latency is under a second; the same code handles the downtime catch-up. Event-driven
firing from the trade stream is an optimisation if this ever matters.

**D3. Last trade price only** (`trigger_on: LAST`). Mark or book-mid triggers are a later option.

**D4. Catch-up on start.** Because evaluation compares the *current* last price with the
trigger, a trigger crossed while the gateway was down fires on the first tick after start.

**D5. Exactly-once firing.** A tick claims due triggers with
`UPDATE ... SET status='FIRING' WHERE status='PENDING' ... RETURNING` under
`FOR UPDATE SKIP LOCKED`, so two gateways never fire the same trigger. The submitted order uses
`client_order_id = 'trg-<trigger_id>'` and idempotency key `trigger:<trigger_id>`; if the process
dies between "FIRING" and "FIRED", the retry replays the same order instead of placing a second.
A trigger stuck in FIRING for more than 60 s is retried.

**D5a. A trigger already reached is refused** at placement with `400 TRIGGER_ALREADY_CROSSED`,
because it would otherwise fire on the next tick. A market with no trades yet accepts any trigger.

**D6. Failure is explicit; a halt is not a failure.** (Revised 16 Nov 2026, see
`FIXES_2026-11-16.md`.) What happens when the fired order is refused depends on why:

| Refusal | Outcome |
|---|---|
| `EXCHANGE_CANCEL_ONLY`, `EXCHANGE_CLOSED` | **Held.** Back to `PENDING` with `held_reason` set; fires on the first pass after trading resumes, whatever the price, however long the halt. Notification `TRIGGER_HELD`. |
| `MARKET_NOT_AVAILABLE`, other HTTP 502–504 | Retried every 2 s for up to 60 s, then `REJECTED`. |
| Insufficient funds (HTTP 502 `INTERNAL` "insufficient funds") | `REJECTED` at once with `INSUFFICIENT_FUNDS`. |
| Anything else (position limit, key cap, contract not open, …) | `REJECTED` at once with the code. |

While the exchange is not `OPEN` the engine claims nothing, so a halt does not burn retries.
A rejected trigger is reported on the `orders` WebSocket channel and as a notification.

**D7. Expiry and cancellation.** `expires_at` (optional) turns a PENDING trigger into
`EXPIRED`. `POST /v1/orders/{trg_…}/cancel`, `cancel-all`, `cancel-batch`, the dead man's switch
and a contract leaving OPEN all cancel PENDING triggers, held ones included. Cancelling a trigger never touches the
position.

**D8. Limits.** At most 50 PENDING triggers per user and 20 per user per ticker (configurable),
so one account cannot flood the engine. Per-key caps apply at placement (count, ticker
allow-list, read-only) and again at fire time through `execute_order`.

## Data model (migration `000027_trigger_orders`)

```sql
CREATE TABLE orders.trigger_orders (
  trigger_id          TEXT PRIMARY KEY,                 -- 'trg_' || uuid
  user_id             TEXT NOT NULL,
  client_order_id     TEXT NOT NULL,
  ticker              TEXT NOT NULL,
  order_json          JSONB NOT NULL,                   -- the OrderInput to submit when it fires
  order_type          TEXT NOT NULL CHECK (order_type IN ('STOP_MARKET','STOP_LIMIT','TAKE_PROFIT','TAKE_PROFIT_LIMIT')),
  trigger_price_ticks BIGINT NOT NULL CHECK (trigger_price_ticks > 0),
  trigger_direction   TEXT NOT NULL CHECK (trigger_direction IN ('LTE','GTE')),  -- fixed at placement
  status              TEXT NOT NULL DEFAULT 'PENDING'
                      CHECK (status IN ('PENDING','FIRING','FIRED','CANCELLED','REJECTED','EXPIRED')),
  api_key_id          TEXT NOT NULL DEFAULT '',
  key_limits_json     TEXT NOT NULL DEFAULT '',
  fired_order_id      TEXT,
  reject_code         TEXT,
  last_price_ticks    BIGINT,                           -- price that fired it
  created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
  fired_at            TIMESTAMPTZ,
  expires_at          TIMESTAMPTZ,
  UNIQUE (user_id, client_order_id)
);
CREATE INDEX idx_trigger_pending ON orders.trigger_orders (ticker) WHERE status IN ('PENDING','FIRING');
CREATE INDEX idx_trigger_user    ON orders.trigger_orders (user_id, created_at DESC);
```

The trigger direction is computed once at placement from the side, action and order type
(table above) and stored, so the engine needs no position lookups.

## API changes (additive, under `/v1`)

- `POST /v1/orders` accepts `order_type` in the four trigger types and `trigger_price_ticks`.
  Futures only; `trigger_price_ticks` inside the contract's price band and on the tick grid;
  `STOP_LIMIT` / `TAKE_PROFIT_LIMIT` need `price_ticks`. Response: `{order: {order_id: "trg_…",
  status: "TRIGGER_PENDING", trigger_price_ticks, …}}`.
- `GET /v1/orders?status=TRIGGER_PENDING` lists them (plus `TRIGGER_FIRED`, `TRIGGER_REJECTED`,
  `TRIGGER_CANCELLED`, `TRIGGER_EXPIRED` for history). `GET /v1/orders/{trg_…}` returns one.
- `POST /v1/orders/{trg_…}/cancel` cancels a pending trigger (idempotent).
- `orders` WebSocket channel: `order_update` frames for triggers with `status` values above.
- CLI: `orders place … --type stop-market --trigger-price 4.20`, `orders list --status trigger-pending`;
  MCP: `place_order` gains `trigger_price`; OpenAPI and docs pages updated.

## Tests

- Unit: the direction table for all four types x long/short; tick-grid and band validation;
  `reduce_only` default; per-user limits.
- Database (against Postgres 16, like the existing migration checks): claim with
  `SKIP LOCKED` from two sessions fires once; stuck FIRING is retried; catch-up after a gap.
- Integration against the running stack (`ops/api_smoke.py` extended): rest a stop on a futures
  book, move the price with a bot-sized trade, see FIRED and the resulting fill; cancel path;
  reject path (no funds) ends REJECTED with the code.

## Phasing

1. **v1 (this design):** the four standalone trigger types, list/get/cancel, WS updates,
   catch-up, limits, CLI, MCP, docs.
2. **v1.1:** attached take-profit/stop-loss on a parent order (OCO): armed when the parent
   fills, sized to the filled quantity, each cancelling the other.
3. **Later:** move the engine into `order-router` for resilience; mark-price triggers.

## Risks to watch

- A stop is only as good as the last trade price: in a thin futures book one small trade can
  trip many stops. Market stops use the existing protection price so they cannot sweep the whole
  book, but they can fill far from the trigger. This is documented on the API page.
- Polling adds one indexed query per ticker with pending triggers every 500 ms. Negligible at
  today's volume; revisit if thousands of tickers carry triggers.
