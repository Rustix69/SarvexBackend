# Sarvex Trading API

This document describes the public Sarvex API currently exposed by `gw-rest`
and `gw-ws`. It is the client-facing contract for applications, bots, and
manual API testing.

The API is JSON over HTTPS. Production base URL:

```text
https://api.sarvaex.com
```

Local Docker base URL:

```text
http://localhost:18080
```

All timestamps are RFC 3339 strings. All counts, sequence numbers, prices,
and money values are integers. Never use floating point for order prices or
money.

## Conventions

### Authentication

Authenticated requests use:

```http
Authorization: Bearer <token>
```

External clients may use a user-scoped API key instead:

```http
X-API-Key: svx_live_<secret>
```

API keys are stored only as hashes, are shown once at creation, and can be
revoked independently. Browser sessions should use JWTs; bots should use API
keys. API keys are scoped to the owning account and never accept a client
supplied replacement `user_id`.

For every endpoint marked `Yes` in the authentication column, send exactly one
of these credential headers. API clients should use the second form:

```http
Authorization: Bearer <token>
```

```http
X-API-Key: svx_live_<secret>
```

The gateway derives `user_id` from the validated credential. Do not send a
client-supplied `user_id` to identify another account. Mutating requests also
require an `Idempotency-Key` header.

`AUTH_MODE=demo` is used for local/demo deployments. The login response token
is an identity token in the form `demo.<base64url(user_id)>`; it is not secure
authentication and must not be used for a real public deployment.

`AUTH_MODE=jwt` enables persistent user authentication. Passwords are stored
as Argon2id hashes and the gateway issues an HS256 JWT with the configured
issuer, audience, and expiration. The JWT secret must be at least 32 bytes.
`AUTH_MODE=demo` remains available only for local/demo compatibility.

### Idempotency

Every mutating request requires a unique `Idempotency-Key` header:

```http
Idempotency-Key: order-20260925-000001
```

The key is scoped to the authenticated user, HTTP method, and request path.
Retrying the same request with the same key returns the stored response.
Reusing a key with a different request body returns `409 IDEMPOTENCY_KEY_REUSED`.
If the first attempt was durably accepted but its result is not known yet,
retries return `409 OPERATION_IN_PROGRESS`; reuse the same key while the
gateway reconciles the original command.

Use a new key for every logical order submission, cancellation, or demo credit.

### Error envelope

Errors use one stable shape:

```json
{
  "error": {
    "code": "INVALID_ARGUMENT",
    "message": "count must be positive"
  }
}
```

Common HTTP statuses:

| Status | Meaning |
|---:|---|
| `400` | Invalid request, enum, price, count, or contract state |
| `401` | Missing or invalid Bearer token or API key |
| `403` | Authenticated but not permitted |
| `404` | Contract, order, or position was not found |
| `409` | Idempotency conflict or state conflict |
| `429` | Rate limited (see Rate limits below) |
| `504` | Upstream deadline exceeded where applicable |
| `502` | Internal service or matching-engine failure |
| `503` | Gateway, database, or matching-engine unavailable |

### Rate limits

Each credential has two budgets per minute: **1200 reads** and **240 writes** (every `POST`, `PUT`,
`PATCH` and `DELETE`; each order in a batch counts as one write). Every response says where you stand:

| Header | Meaning |
|---|---|
| `X-RateLimit-Limit` | units allowed per minute in the bucket this request used |
| `X-RateLimit-Remaining` | units left in the current window |
| `X-RateLimit-Reset` | whole seconds until the window resets |
| `X-RateLimit-Bucket` | `read` or `write` (the two budgets are separate; the headers describe the one the request used) |

A refused request is `429 RATE_LIMITED` with `Retry-After` set to the same wait. `Remaining` is read
after the request ran, so a batch that charged extra units is already counted. Clients that watch
`Remaining` can slow down before they are refused.

**Error codes.** Errors the gateway raises itself use the codes in this document (`INVALID_ARGUMENT`,
`LIMIT_CANNOT_BE_RAISED`, …). Errors passed through from another service carry that service's status
name without underscores, for example `NOTFOUND` or `INVALIDARGUMENT`. Branch on the HTTP status for
those, or accept both spellings.

### Implemented endpoint inventory

The current REST gateway exposes these routes:

| Method | Path | Auth | Idempotency key |
|---|---|---|---|
| `GET` | `/healthz`, `/readyz`, `/metrics`, `/v1/health/overview` | No | No |
| `POST` | `/v1/auth/register`, `/v1/auth/login` | No | No |
| `GET` | `/v1/markets`, `/v1/markets/{ticker}`, `/v1/markets/{ticker}/orderbook`, `/v1/markets/{ticker}/fills`, `/v1/markets/{ticker}/open-interest`, `/v1/markets/{ticker}/settlement`, `/v1/series`, `/v1/events`, `/v1/events/{event_ticker}`, `/v1/events/{event_ticker}/resolution`, `/v1/events/{event_ticker}/implied`, `/v1/events/{event_ticker}/implied/history`, `/v1/series/{series_ticker}/curve`, `/v1/markets/{ticker}/flow`, `/v1/markets/{ticker}/quotes` | No | No |
| `GET` | `/v1/orders`, `/v1/orders/{order_id}`, `/v1/account/profile`, `/v1/account/balance`, `/v1/account/risk`, `/v1/account/history`, `/v1/account/fills`, `/v1/positions`, `/v1/positions/{ticker}` | Yes | No |
| `GET` | `/v1/account/api-keys` | Yes | No |
| `POST` | `/v1/account/api-keys` | Yes | No |
| `DELETE` | `/v1/account/api-keys/{key_id}` | Yes | No |
| `POST` | `/v1/orders`, `/v1/orders/{order_id}/cancel` | Yes | Yes |
| `POST` | `/v1/demo/deposits/credit` | Yes | Yes |
| `POST` | `/v1/rfqs`, `/v1/rfqs/{rfq_id}/quotes`, `/v1/rfqs/{rfq_id}/cancel`, `/v1/rfqs/{rfq_id}/quotes/{quote_id}/cancel`, `/v1/rfqs/{rfq_id}/quotes/{quote_id}/accept` | Yes | Yes |
| `GET` | `/v1/rfqs`, `/v1/rfqs/{rfq_id}`, `/v1/rfqs/{rfq_id}/quotes` | Yes | No |
| `GET` | `/v1/account/limits`, `/v1/account/portfolio`, `/v1/account/notifications` | Yes | No |
| `PUT` | `/v1/account/limits` | Yes | Yes |
| `POST` | `/v1/account/notifications/read` | Yes | No |

The WebSocket gateway is documented separately in [WebSocket API](#websocket-api).

## Authentication

### Register

```http
POST /v1/auth/register
Content-Type: application/json
```

Request:

```json
{
  "name": "Alice Trader",
  "user_id": "alice_1",
  "email": "alice@example.com",
  "password": "a-long-password-12"
}
```

Registration creates the authenticated user, zero-balance ledger accounts,
default risk limits, and a JWT. User IDs and normalized email addresses are
unique. No demo funds are granted automatically.

### Login

```http
POST /v1/auth/login
Content-Type: application/json
```

Request:

```json
{
  "email": "alice@example.com",
  "password": "a-long-password-12"
}
```

The login identifier may be either `email` or `user_id`. Password is required
in JWT mode and ignored in demo mode.

Response `200`:

```json
{
  "token": "<jwt-or-demo-token>",
  "token_type": "Bearer",
  "name": "Alice Trader",
  "user_id": "alice_1",
  "email": "alice@example.com"
}
```

### Manage API keys

```http
POST /v1/account/api-keys
Authorization: Bearer <token>
Content-Type: application/json
```

Request:

```json
{
  "name": "trading-bot",
  "scopes": ["markets:read", "account:read", "orders:read", "fills:read", "trading:write"],
  "expires_at": "2027-01-01T00:00:00Z"
}
```

The response contains the plaintext `key` exactly once. Store it securely.
Later list calls return metadata and the key prefix, never the secret:

```http
GET /v1/account/api-keys
DELETE /v1/account/api-keys/{key_id}
```

The delete operation revokes a key. Supported scopes are
`markets:read`, `account:read`, `orders:read`, `fills:read`, `trading:write`,
and `websocket:read`.

### Get profile

```http
GET /v1/account/profile
Authorization: Bearer <token>
```

The response contains the authenticated display name, user ID, email, account
status, and creation time. Password material is never returned; the profile
only reports that a password is configured.

## Service Health

These endpoints do not require authentication:

```http
GET /healthz
GET /readyz
GET /metrics
GET /v1/health/overview
```

`/healthz` and `/readyz` return a small service status object. The overview
returns `summary.running`, `summary.total`, `summary.not_running`, and an
`items` array containing service name, kind, status, latency, and probe detail.
The Prometheus endpoint is plain text.

## Public Market Data

### List markets

```http
GET /v1/markets?state=OPEN&series_ticker=XLSX-STANDARD&kind=BINARY&event_ticker=XEV-STD-ECO-01&underlying=bitcoin&category=Crypto&expected_resolution_from=<RFC3339>&expected_resolution_to=<RFC3339>&limit=50&cursor=<cursor>
```

All query parameters are optional:

| Parameter | Type | Description |
|---|---|---|
| `state` | string | `DRAFT`, `LISTED`, `OPEN`, `HALTED`, `CLOSED`, `RESOLVING`, `SETTLED`, or `CANCELLED` |
| `series_ticker` | string | Restrict to one series |
| `kind` | string | `BINARY`, `FUTURES` (or `SCALAR`), or the numbers `1` / `2` used in responses |
| `event_ticker` | string | Restrict to one event |
| `underlying` | string | Case-insensitive underlying search |
| `category` | string | Settlement-rule category |
| `expected_resolution_from` | RFC3339 | Earliest expected resolution time |
| `expected_resolution_to` | RFC3339 | Latest expected resolution time |
| `limit` | integer | `1` to `500`; default `50` |
| `cursor` | string | Cursor returned by the previous response |

Response `200`:

```json
{
  "contracts": [
    {
      "ticker": "SX-FEDDEC-26OCT-H25",
      "event_ticker": "XEV-STD-ECO-01",
      "series_ticker": "XLSX-STANDARD",
      "kind": 1,
      "question": "Will the FOMC raise the federal funds target range by exactly 25 bp at its 27-28 Oct 2026 meeting?",
      "underlying": "",
      "tick_size": 1,
      "min_price_ticks": 1,
      "max_price_ticks": 99,
      "lower_bound_ticks": 1,
      "upper_bound_ticks": 99,
      "multiplier_micro_usdc": 0,
      "divider": 100,
      "multiplier_micro_per_display_unit": 0,
      "tick_value_micro": 0,
      "max_order_size": 100000,
      "position_limit_per_user": 250000,
      "state": 3,
      "listed_at": "2026-01-01T00:00:00Z",
      "open_at": "2026-01-01T00:00:00Z",
      "close_at": "2026-10-28T23:59:00Z",
      "expected_resolution_at": "2026-10-28T23:59:00Z",
      "settlement_source": "Source agency and Sarvex oracle policy",
      "oracle_policy": "ADMIN",
      "settlement_rule": {},
      "close_global_seq": 0
    }
  ],
  "next_cursor": ""
}
```

`kind` and `state` are returned as protobuf enum integers, and since 27 Nov 2026
also as names in `kind_name` (`BINARY`, `FUTURES`) and `state_name` (`OPEN`,
`CLOSED`, …). The `kind` and `state` filters accept either form; an
unrecognised `state` is now `400 INVALID_ARGUMENT` (it used to be ignored,
returning every state).

| `kind` | Meaning |
|---:|---|
| `1` | Binary |
| `2` | Scalar/futures |

| `state` | Meaning |
|---:|---|
| `1` | Draft |
| `2` | Listed |
| `3` | Open |
| `4` | Closed |
| `5` | Resolving |
| `6` | Settled |
| `7` | Cancelled |
| `8` | Halted |

### Get one market

```http
GET /v1/markets/{ticker}
```

Response `200` is one contract object with the same fields as an item in the
list response.

### Discover series

```http
GET /v1/series?limit=100&cursor=<cursor>
```

Response `200`:

```json
{
  "series": [
    {
      "series_ticker": "XLSX-STANDARD",
      "title": "Standard demo contracts",
      "description": "Deterministic Sarvex catalog"
    }
  ],
  "next_cursor": ""
}
```

### Discover events

```http
GET /v1/events?series_ticker=XLSX-STANDARD&expected_resolution_from=<RFC3339>&expected_resolution_to=<RFC3339>&limit=100&cursor=<cursor>
GET /v1/events/{event_ticker}
```

The event response includes `event_ticker`, `series_ticker`, `title`,
`description`, and `expected_resolution_at`. Event discovery is public market
metadata and does not require authentication.

### Chart data: implied result, history, series curve, order flow

Public, read-only. Prices are YES prices in ticks of a $1 contract (46 = 46% chance). The current price of
a strike is its book mid when both sides are quoted, otherwise its last trade (`price_source` says which).

```http
GET /v1/events/{event_ticker}/implied
GET /v1/events/{event_ticker}/implied/history?interval=1h&from=<RFC3339|unix>&to=<RFC3339|unix>&limit=500
GET /v1/series/{series_ticker}/curve?limit=100
GET /v1/markets/{ticker}/flow?interval=15m&from=&to=&limit=500
GET /v1/markets/{ticker}/quotes?interval=15m&from=&to=&limit=500
```

**Quote history.** gw-rest samples the best bid and ask of every open market once a minute and keeps 30 days
(a row is stored when the quote changes, and at least every 15 minutes). `quotes` returns the last quote in each
bucket, oldest first: `{ts, bid, ask, mid}` in cents; a side is `null` when that side of the book was empty and
`mid` is set only when both are quoted. `seed` is the last quote before `from` (or `null`) so a chart can carry
it into the first buckets. History starts on the day the sampler shipped.

**Implied result.** For an event whose binary contracts are strikes (`SX-{EVENT}-T{strike}`, above or below
the strike), the result the market implies is the probability-weighted average of the ranges between
strikes: P(above K) is each strike's price; the chance of each range is the difference between neighbouring
strikes; the outer ranges sit half a strike step beyond the ladder. Prices out of order (a higher strike
priced above a lower one) are averaged first (`smoothed: true`). Example: strikes 3.00 / 3.25 / 3.50 at
66 / 46 / 30 imply 3.23.

```json
{
  "event_ticker": "USCPIYOY-26DEC", "series_ticker": "USCPIYOY", "title": "...", "expected_resolution_at": "...",
  "strikes": [{"ticker": "SX-USCPIYOY-26DEC-T3.00", "strike": 3.0, "comparator": "above", "price_ticks": 66.0, "price_source": "book_mid"}],
  "implied": {
    "expected": 3.2305, "median": {"value": 3.2, "bound": null}, "step": 0.25, "smoothed": false,
    "tail_mass": 0.64, "strikes_priced": 3,
    "curve": [{"strike": 3.0, "ticker": "...", "raw": 0.66, "above": 0.66}],
    "buckets": [{"lo": null, "hi": 3.0, "mid": 2.875, "prob": 0.34}]
  }
}
```

`implied` is `null` with fewer than two priced strikes. `tail_mass` is the chance outside the listed
strikes; above about 0.2 the estimate is rough. `median.bound` is `below` / `above` when the median lies
outside the ladder.

**History** returns `{interval, interval_seconds, unit, points: [{ts, value, strikes}]}` (`ts` in unix ms),
one point per bucket in which a strike traded; each strike carries its latest close, untraded strikes are
left out, and the last point uses current prices. With a single strike, `unit` is `percent` and values are
its chance.

**Series curve** returns `{series_ticker, realized: [...], implied: [...]}`, one point per event at its
expected resolution time: `realized` for events with a FINALIZED result (numeric value ÷ the event's outcome
divider), `implied` for the others (from their open strikes). Each point is `{ts, value, event_ticker,
title, strikes}`.

**Order flow** returns `{ticker, interval, interval_seconds, from, to, truncated, buckets: [...]}`. Each
bucket is `{ts, yes_micro_usdc, no_micro_usdc, yes_contracts, no_contracts, fills,
net_cumulative_micro_usdc}`: Yes buying is a taker buying YES or selling NO (paying the YES price); No
buying is a taker buying NO or selling YES (paying 100 − the YES price). Only buckets with fills are
returned; at most 50,000 fills are read per request (`truncated: true` when the cap was hit).

### Read resolution and settlement

```http
GET /v1/events/{event_ticker}/resolution
GET /v1/markets/{ticker}/settlement
```

The resolution response includes its status, numeric or categorical outcome,
attestations, sources, and proposal/finalization timestamps.

An event that nothing has been proposed for yet (the normal state of an open
event) returns `200` with `status: "PENDING"`:

```json
{ "event_ticker": "XEV-STD-ECO-01", "status": "PENDING", "outcome": null,
  "numeric_value": null, "categorical_value": null, "attestations": [],
  "proposed_at": null, "finalized_at": null }
```

An unknown event returns `404 NOT_FOUND`. `status` is `PENDING`, `PROPOSED`,
`DISPUTED` or `FINALIZED`. `outcome` is the final result and is set only when
`FINALIZED`: the categorical value when there is one, otherwise the numeric
value. A proposed value is visible earlier in `numeric_value` /
`categorical_value`. (Before 27 Nov 2026 an event without a resolution returned
`502 INTERNAL "resolution not found"`.) The settlement
response is available after settlement completes and includes the payout per
contract, total payout, and number of positions settled. These are read-only
endpoints; resolution proposal, finalization, and settlement execution remain
internal/admin workflows.

### Get an order-book snapshot

```http
GET /v1/markets/{ticker}/orderbook?depth=20
```

`depth` is clamped to `1` through `100`; the default is `20`.

Response `200`:

```json
{
  "ticker": "SX-FEDDEC-26OCT-H25",
  "seq": 1842,
  "ts": "2026-09-25T09:10:00Z",
  "bids": [
    { "price_ticks": 49, "total_qty": 120, "order_count": 8 }
  ],
  "asks": [
    { "price_ticks": 51, "total_qty": 96, "order_count": 6 }
  ]
}
```

`bids` and `asks` are the single book in YES prices. For binary contracts,
`price_ticks` is cents, so `49` is `$0.49`.

Binary contracts also return the book Kalshi-style, read from each outcome:
`yes` is the YES bids and `no` is the NO bids, each best first, plus the best
prices they imply. There is one book underneath: a NO bid at `q` is a YES ask
at `100 − q`, so a YES bid at `p` and a NO bid at `q` trade whenever
`p + q ≥ 100`.

```json
{
  "bids": [{ "price_ticks": 49, "total_qty": 120, "order_count": 8 }],
  "asks": [{ "price_ticks": 51, "total_qty": 96, "order_count": 6 }],
  "yes":  [{ "price_ticks": 49, "total_qty": 120, "order_count": 8 }],
  "no":   [{ "price_ticks": 49, "total_qty": 96, "order_count": 6 }],
  "best": { "yes_bid": 49, "yes_ask": 51, "no_bid": 49, "no_ask": 51 }
}
```

For futures/scalar contracts, use the contract's `divider`,
`tick_value_micro`, and multiplier metadata instead of assuming cents; they
have no `yes` / `no` views.

### List fills for a market

```http
GET /v1/markets/{ticker}/fills?from_global_seq=0&to_global_seq=0&from_time=<RFC 3339>&to_time=<RFC 3339>&limit=100&cursor=<cursor>
```

`from_time` and `to_time` (RFC 3339, both optional) bound the fills by time. Fills come oldest first, so with a
`limit` the earliest fills inside the window are returned.

A fill's `price_ticks` is the YES-book price it executed at. Binary fills also
carry `yes_price_ticks` and `no_price_ticks` (which add up to 100), and
`/v1/account/fills` adds `outcome_price_ticks`: the price on the side the order
was stored on. The gateway stores a NO order as the opposite YES order at the
complement price (a NO buy at 40 is stored as a YES sell at 60), so for a NO
trader `side`, `action` and `outcome_price_ticks` describe that YES order and
`no_price_ticks` (40) is the price they paid.

Response `200`:

```json
{
  "fills": [
    {
      "fill_id": "fill-123",
      "ticker": "SX-FEDDEC-26OCT-H25",
      "global_seq": 8201,
      "contract_seq": 421,
      "maker_side": "YES",
      "maker_action": "BUY",
      "taker_side": "NO",
      "taker_action": "BUY",
      "price_ticks": 51,
      "yes_price_ticks": 51,
      "no_price_ticks": 49,
      "count": 10,
      "aggressor_side": "NO",
      "ts": "2026-09-25T09:10:00Z"
    }
  ],
  "next_cursor": ""
}
```

This endpoint is public, anonymised market data: it never contains user ids,
order ids, hold ids or fees, so a trade cannot be linked to an account or an
order. (Before 16 Nov 2026 it returned those fields; they were removed.) For
your own fills with order ids and fees use `GET /v1/account/fills`; for live
updates use the authenticated `orders` or `private` WebSocket channels.

### Get open interest

```http
GET /v1/markets/{ticker}/open-interest
```

Response `200`:

```json
{
  "ticker": "SXF-FFUB-26OCT",
  "total_open_long": 120,
  "total_open_short": 120,
  "as_of_global_seq": 8201,
  "as_of": "2026-09-25T09:10:00Z"
}
```

## Trading

### Submit an order

```http
POST /v1/orders
X-API-Key: svx_live_<secret>
Idempotency-Key: order-20260925-000001
Content-Type: application/json
```

Request:

```json
{
  "client_order_id": "client-order-000001",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "side": "YES",
  "action": "BUY",
  "order_type": "LIMIT",
  "price_ticks": 51,
  "count": 10,
  "tif": "GTC",
  "post_only": false,
  "reduce_only": false,
  "stp": "UNSPECIFIED",
  "expires_at": null
}
```

The accepted request fields are:

| Field | Type | Required | Description |
|---|---|---:|---|
| `client_order_id` | string | yes | Client-generated id for reconciliation |
| `ticker` | string | yes | Open contract ticker |
| `side` | string | yes | Binary: `YES`/`NO`; futures: `LONG`/`SHORT` |
| `action` | string | yes | `BUY` or `SELL` |
| `order_type` | string | no | `LIMIT` or `MARKET`; `type` is accepted as an alias. Futures also accept the trigger types `STOP_MARKET`, `STOP_LIMIT`, `TAKE_PROFIT`, `TAKE_PROFIT_LIMIT` (see Trigger orders) |
| `price_ticks` | integer | limit | Positive, tick-aligned limit price, in the `side`'s own terms: `NO` at `40` pays 40¢ per NO contract (it rests on the book as a YES ask at 60¢) |
| `count` | integer | yes | Positive contract quantity |
| `tif` | string | no | `GTC`, `IOC`, or `FOK`; default is `GTC` |
| `post_only` | boolean | no | Reject/cancel if the order would immediately take liquidity |
| `reduce_only` | boolean | no | Restrict the order to reducing an existing position. Default `false`; for trigger orders the default is `true` |
| `trigger_price_ticks` | integer | trigger types | The last trade price that arms a trigger order (see Trigger orders) |
| `stp` | string | no | `TAKER_AT_CROSS`, `MAKER`, or `UNSPECIFIED` |
| `expires_at` | timestamp/null | no | RFC 3339 expiry for supported order lifecycles |

For a market order, send `order_type: "MARKET"`. The gateway reads the live
opposite-side quote, derives a bounded protection price, and submits the order
as IOC. `price_ticks` may be `0` for this request because the gateway derives
the protection price. A market order is rejected with
`MARKET_NOT_AVAILABLE` when no live opposite-side quote exists.

Binary order example:

```json
{
  "client_order_id": "bin-000001",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "side": "YES",
  "action": "BUY",
  "order_type": "LIMIT",
  "price_ticks": 51,
  "count": 10,
  "tif": "GTC"
}
```

Futures/scalar order example:

```json
{
  "client_order_id": "future-000001",
  "ticker": "SXF-USCPIYOY-26SEP",
  "side": "LONG",
  "action": "BUY",
  "order_type": "LIMIT",
  "price_ticks": 430,
  "count": 2,
  "tif": "GTC"
}
```

Response `200`:

```json
{
  "order": {
    "order_id": "ord-123",
    "client_order_id": "client-order-000001",
    "user_id": "demo-user-1",
    "ticker": "SX-FEDDEC-26OCT-H25",
    "side": "YES",
    "action": "BUY",
    "price_ticks": 51,
    "count": 10,
    "filled_count": 10,
    "remaining_count": 0,
    "tif": "GTC",
    "post_only": false,
    "reduce_only": false,
    "stp": "UNSPECIFIED",
    "status": "FILLED",
    "created_at": "2026-09-25T09:10:00Z",
    "updated_at": "2026-09-25T09:10:00Z",
    "expires_at": null,
    "hold_id": "hold-123",
    "avg_fill_price_ticks": 51
  },
  "fills": [
    {
      "fill_id": "fill-123",
      "order_id": "ord-123",
      "ticker": "SX-FEDDEC-26OCT-H25",
      "price_ticks": 51,
      "count": 10,
      "aggressor_side": "YES",
      "fee_micro_usdc": 0,
      "ts": "2026-09-25T09:10:00Z",
      "seq": 8201
    }
  ],
  "reject_code": "",
  "reject_reason": ""
}
```

An accepted request can still return an order with `OPEN`, `PARTIAL`,
`CANCELLED`, or `REJECTED` status depending on liquidity, TIF, risk, and
matching results. Always inspect `order.status`, `filled_count`, and
`remaining_count`; do not infer execution from HTTP `200` alone.

### List the authenticated user's orders

```http
GET /v1/orders?ticker=SX-FEDDEC-26OCT-H25&status=OPEN&limit=100&cursor=<cursor>
Authorization: Bearer <token>
```

`status` accepts `PENDING`, `OPEN`, `PARTIAL`, `FILLED`, `CANCELLED`,
`REJECTED`, or `EXPIRED`.

Response `200`:

```json
{
  "orders": [
    {
      "order_id": "ord-123",
      "client_order_id": "client-order-000001",
      "user_id": "demo-user-1",
      "ticker": "SX-FEDDEC-26OCT-H25",
      "side": "YES",
      "action": "BUY",
      "price_ticks": 51,
      "count": 10,
      "filled_count": 4,
      "remaining_count": 6,
      "cancelled_count": 0,
      "expired_count": 0,
      "tif": "GTC",
      "post_only": false,
      "reduce_only": false,
      "stp": "UNSPECIFIED",
      "status": "PARTIAL",
      "created_at": "2026-09-25T09:10:00Z",
      "updated_at": "2026-09-25T09:10:01Z",
      "expires_at": null,
      "hold_id": "hold-123",
      "avg_fill_price_ticks": 51
    }
  ],
  "next_cursor": ""
}
```

### Get one order

```http
GET /v1/orders/{order_id}
Authorization: Bearer <token>
```

Response `200` is one order object. Users can only retrieve their own orders.

### Cancel an order

```http
POST /v1/orders/{order_id}/cancel
Authorization: Bearer <token>
Idempotency-Key: cancel-20260925-000001
Content-Type: application/json
```

The request body is currently ignored and may be `{}`:

```json
{}
```

Response `200`:

```json
{
  "order": {
    "order_id": "ord-123",
    "status": "CANCELLED",
    "count": 10,
    "filled_count": 4,
    "remaining_count": 0,
    "cancelled_count": 6,
    "expired_count": 0
  },
  "reject_code": "",
  "reject_reason": ""
}
```

Cancellation is idempotent at the gateway using the same key. A filled or
already terminal order may return a rejection/state error from the router.

### Amend orders

There is currently no public REST amend route. The internal protobuf contract
contains `AmendOrder`, but clients must not call it over REST until a gateway
route and idempotency contract are added.

## Account and Portfolio

### Get balance

```http
GET /v1/account/balance
Authorization: Bearer <token>
```

Response `200`:

```json
{
  "user_id": "demo-user-1",
  "cash_micro_usdc": 10000000000,
  "held_micro_usdc": 5100000,
  "total_micro_usdc": 10005100000
}
```

Values are micro-USDC. Divide by `1_000_000` for display only.

### Get private fill history

```http
GET /v1/account/fills?ticker=SX-FEDDEC-26OCT-H25&order_id=ord-123&from_global_seq=0&to_global_seq=0&from_time=<RFC3339>&to_time=<RFC3339>&limit=100&cursor=<cursor>
Authorization: Bearer <token>
```

The endpoint returns only fills involving the authenticated account. It is
safe to use for reconciliation after a WebSocket disconnect. Counterparty user,
order, and hold identifiers are never returned.

Response `200`:

```json
{
  "fills": [
    {
      "fill_id": "fill-123",
      "ticker": "SX-FEDDEC-26OCT-H25",
      "global_seq": 8201,
      "contract_seq": 421,
      "order_id": "ord-123",
      "role": "TAKER",
      "side": "YES",
      "action": "BUY",
      "price_ticks": 51,
      "count": 10,
      "aggressor_side": "YES",
      "fee_micro_usdc": 0,
      "ts": "2026-09-25T09:10:00Z"
    }
  ],
  "next_cursor": "8201"
}
```

### Get account ledger history

```http
GET /v1/account/history?limit=100&cursor=<cursor>
Authorization: Bearer <token>
```

Response `200`:

```json
{
  "entries": [
    {
      "tx_id": "tx-123",
      "account_code": "USER:demo-user-1:CASH",
      "direction": "CR",
      "amount_micro_usdc": 10000000000,
      "running_balance_micro_usdc": 10000000000,
      "reason_code": "DEMO_DEPOSIT",
      "posted_at": "2026-09-25T09:00:00Z",
      "memo": "demo funding"
    }
  ],
  "next_cursor": ""
}
```

### Get aggregate account risk

```http
GET /v1/account/risk
Authorization: Bearer <token>
```

This read-only view combines the authenticated account's ledger balance, open
positions, working orders, and configured risk limits. It does not replace the
risk service's pre-trade decision and does not create or modify holds.

Response `200`:

```json
{
  "user_id": "demo-user-1",
  "cash_micro_usdc": 10000000000,
  "held_micro_usdc": 5100000,
  "total_micro_usdc": 10005100000,
  "available_collateral_micro_usdc": 10000000000,
  "equity_micro_usdc": 10005100000,
  "position_cost_micro_usdc": 5100000,
  "realized_pnl_micro_usdc": 0,
  "unrealized_pnl_micro_usdc": 0,
  "open_positions": 1,
  "open_orders": 1,
  "as_of_global_seq": 8201,
  "limits": {
    "user_id": "demo-user-1",
    "kyc_tier": 1,
    "max_order_size_micro_usdc": 100000000,
    "daily_loss_limit_micro_usdc": 10000000,
    "per_contract_position_limit": {
      "SX-FEDDEC-26OCT-H25": 100
    }
  },
  "calculation_basis": {
    "available_collateral": "ledger cash balance; held collateral is reported separately",
    "equity": "ledger total balance plus position unrealized P&L",
    "position_cost": "sum of absolute net quantity multiplied by absolute average cost"
  }
}
```

The endpoint returns the configured limits from `risk-svc`; it does not invent
defaults when a user has no risk profile. A missing profile is returned as the
upstream error so account risk cannot be mistaken for an approved trading
limit.

### Credit demo funds

This endpoint is for demo/devnet accounts only.

```http
POST /v1/demo/deposits/credit
X-API-Key: svx_live_<secret>
Idempotency-Key: deposit-20260925-000001
Content-Type: application/json
```

Request using micro-USDC:

```json
{
  "amount_micro_usdc": 10000000000,
  "note": "demo funding"
}
```

Or using whole USDC:

```json
{
  "amount_usdc": 10000,
  "note": "demo funding"
}
```

Response `200`:

```json
{
  "ok": true,
  "balance": {
    "user_id": "demo-user-1",
    "cash_micro_usdc": 10000000000,
    "held_micro_usdc": 0,
    "total_micro_usdc": 10000000000
  }
}
```

### List positions

```http
GET /v1/positions?include_closed=false&limit=100&cursor=<cursor>
Authorization: Bearer <token>
```

`include_closed=false` excludes retained zero-quantity positions.
`include_closed=true` includes them when the account needs realized P&L or
historical records. `limit` is clamped to `1` through `500`; `next_cursor`
is a ticker cursor that preserves this filter.

Response `200`:

```json
{
  "positions": [
    {
      "user_id": "demo-user-1",
      "ticker": "SX-FEDDEC-26OCT-H25",
      "net_qty": 10,
      "avg_cost_micro_usdc": 510000,
      "realized_pnl_micro_usdc": 0,
      "unrealized_pnl_micro_usdc": 0,
      "updated_at": "2026-09-25T09:10:00Z",
      "last_global_seq": 8201
    }
  ],
  "next_cursor": ""
}
```

### Get one position

```http
GET /v1/positions/{ticker}
Authorization: Bearer <token>
```

Response `200` is one position object with the fields shown above.

## API expansion (Phase A)

Additive endpoints; nothing above changes. Design and roadmap: `API_EXPANSION_PLAN.md`.

### Exchange metadata

| Route | Auth | Returns |
|---|---|---|
| `GET /v1/time` | none | `{server_time, epoch_ms}` |
| `GET /v1/exchange/status` | none | `{mode, configured_mode, exchange_active, trading_active, new_orders_allowed, cancels_allowed, in_maintenance, message, maintenance_starts_at, maintenance_ends_at, updated_at, protocol_version, server_time}` |
| `GET /v1/exchange/schedule` | none | `{trading_hours, status, contracts_closing_next_7d:[{ticker, event_ticker, close_at, expected_resolution_at}]}` |
| `GET /v1/fees` | none | `{taker_fee_bps, maker_fee_bps, maker_incentive_bps, fee_basis, rounding, example}` |
| `GET /v1/account/fees` | `account:read` | 30-day maker/taker contracts and fees paid, plus the schedule |

Fees are defined in one place, `services/crates/sarvex-domain/src/fees.rs`. Takers pay
`TAKER_FEE_BPS` (0 at launch), makers pay nothing and earn `MAKER_INCENTIVE_BPS`.

The fee is charged on the price of the side you trade: buying YES at 51¢ is charged on 51¢
per contract, buying NO at 49¢ on 49¢, selling YES you hold at 55¢ on 55¢, selling NO you
hold at 45¢ on 45¢. Futures are charged on `price × tick value × count`. The fee on a fill
is final once the fill is posted, a moment after it trades.

When an order is placed, the worst-case taker fee is reserved in its hold alongside the
opening cost; on a fill the fee is taken from that hold (or from cash when the order has no
hold, e.g. a closing order) and credited to `REVENUE:TRADING_FEES`; any unused reserve is
released with the rest of the hold. Every fill leg is recorded in `orders.fill_fees`,
including a fee of 0, so the fee history is complete even while trading is free.

### Maker incentives

Makers earn `MAKER_INCENTIVE_BPS` of the notional they provided, paid once per UTC day
after the day is over. `GET /v1/account/incentives?limit=` (`account:read`) returns
`{maker_incentive_bps, total_paid_micro_usdc, incentives:[{date, maker_notional_micro_usdc,
maker_fills, incentive_bps, incentive_micro_usdc, paid_at}]}`, newest first, including days
where the incentive was 0. The credit appears in `GET /v1/account/activity` as a `cash` item
with `reason_code: MAKER_INCENTIVE`. Trades against yourself earn nothing.

Operators pay a day with
`order-router pay-maker-incentives [YYYY-MM-DD|yesterday] [--apply] [--force]` (dry run
without `--apply`), or set `MAKER_INCENTIVE_AUTOPAY=true` on `order-router` to pay yesterday
automatically.

### Exchange mode

The exchange is always in one of three modes, enforced by the gateway and again by the order
router:

| `mode` | New orders, amends, batch, close position | Cancels | Reads |
|---|---|---|---|
| `OPEN` | yes | yes | yes |
| `CANCEL_ONLY` | no — `503 EXCHANGE_CANCEL_ONLY` | yes | yes |
| `CLOSED` | no — `503 EXCHANGE_CLOSED` | no — `503 EXCHANGE_CLOSED` | yes |

A refusal looks like this, with `Retry-After` when a maintenance window says when trading
resumes:

```json
{ "error": { "code": "EXCHANGE_CANCEL_ONLY", "message": "the exchange is in cancel-only mode; new orders are not accepted, cancels are (matching engine upgrade)", "mode": "CANCEL_ONLY", "maintenance_ends_at": null } }
```

Orders expiring and the dead man's switch keep working in every mode. Resting orders are
not removed by a mode change. Subscribe to the `exchange` WebSocket channel to be told the
moment the mode changes.

Operators change the mode on any host that runs `order-router` (running routers pick it up
within a second):

```text
order-router exchange-mode show
order-router exchange-mode cancel-only --message "matching engine upgrade" --by ops
order-router exchange-mode closed
order-router exchange-mode open
order-router exchange-mode maintenance --from 2026-11-15T02:00:00Z --to 2026-11-15T03:00:00Z --during cancel-only --message "weekly maintenance"
order-router exchange-mode clear-maintenance
```

A maintenance window switches to its mode at `--from` and back at `--to` by itself.

### Market history

| Route | Query | Returns |
|---|---|---|
| `GET /v1/markets/{ticker}/trades` | `from_ts`, `to_ts` (RFC 3339 or unix seconds), `limit` ≤ 1000 | newest first: `{trade_id, global_seq, contract_seq, price_ticks, count, aggressor_side, ts}` |
| `GET /v1/markets/{ticker}/candles` | `interval` = `1m\|5m\|15m\|1h\|4h\|1d` (default `1h`), `from`, `to`, `limit` ≤ 1000 | oldest first: `{ts, open, high, low, close, volume, trades, vwap}` in ticks; buckets without trades are omitted |
| `GET /v1/markets/{ticker}/stats` | — | `{last_price_ticks, last_trade_ts, price_change_24h_ticks, volume_24h, trades_24h, high_24h_ticks, low_24h_ticks, volume_total, best_bid, best_ask, open_interest}` |
| `GET /v1/markets/stats` | `tickers=a,b,c` (≤ 200) or none for every OPEN market | `{count, stats:[…]}` without book fields |

### Trading

All require `trading:write` and an `Idempotency-Key`.

`POST /v1/orders/{order_id}/amend`

```json
{ "price_ticks": 52, "count": 10, "allow_cancel_replace": true }
```

Tries an in-place amend. When the engine cannot (the hold would change, or the event is
margined) and `allow_cancel_replace` is true (default), the order is cancelled and the
remaining quantity re-submitted as a new order. The response is an order response plus
`"amended_via": "IN_PLACE" | "CANCEL_REPLACE" | "NONE"` and, for a replace,
`cancelled_order`. A replaced order has a new `order_id` and loses queue priority; if the
replacement is refused the response says `reject_code: "REPLACEMENT_FAILED"` and the
original stays cancelled. The replacement keeps the original's time in force,
`post_only`, `reduce_only`, self-trade setting and `expires_at`; an order at or within a
second of its expiry is refused with `ORDER_EXPIRING` and left untouched.

`POST /v1/orders/batch`

```json
{ "orders": [ { "client_order_id": "a1", "ticker": "SX-…", "side": "YES", "action": "BUY", "price_ticks": 51, "count": 10 } ] }
```

1–20 orders, each with a unique `client_order_id`. Orders are processed in sequence, not
atomically. **Each order in a batch counts as one request against the write rate limit**
(the same for each id in `cancel-batch`): a batch that does not fit in the remaining
allowance is refused whole with `429 RATE_LIMITED` and places nothing. Response: `{results:[{index, status, body}], accepted, failed}` where `body` is
what `POST /v1/orders` would have returned for that order.

`POST /v1/orders/cancel-batch` `{ "order_ids": ["ord_…"] }` (1–50) and
`POST /v1/orders/cancel-all` `{ "ticker": "SX-…" }` (ticker optional) both return
`{cancelled:[order_id], failed:[{order_id, reject_code, reject_reason}]}`.

`POST /v1/positions/{ticker}/close` `{ "count": 5, "price_ticks": 48 }` (both optional)
sells the side held with a reduce-only order: a market IOC by default, a GTC limit when
`price_ticks` is given. Returns the order response plus `position_before` and `closing`.
`400 NO_POSITION` when flat.

### Trigger orders (futures)

A stop or take-profit that waits for the market. It reserves nothing and does not touch the
book; when the last trade price reaches the trigger, the exchange places an ordinary order for
you. Futures only: on a binary contract the answer is `400 TRIGGER_NOT_SUPPORTED`.

Place one with `POST /v1/orders` and an `order_type` of:

| `order_type` | When it fires | What it places | Needs |
|---|---|---|---|
| `STOP_MARKET` | price moves **against** the position to the trigger | market order (IOC) | `trigger_price_ticks` |
| `STOP_LIMIT` | same | limit order at `price_ticks` | `trigger_price_ticks`, `price_ticks` |
| `TAKE_PROFIT` | price moves **in favour** to the trigger | market order (IOC) | `trigger_price_ticks` |
| `TAKE_PROFIT_LIMIT` | same | limit order at `price_ticks` | `trigger_price_ticks`, `price_ticks` |

Which way "against" is follows the order you place. Closing a long (`LONG` + `SELL`, or `SHORT` +
`BUY`): a stop fires when the last price is **at or below** the trigger, a take-profit when it is
**at or above**. Closing a short is the mirror image. The stored direction is returned as
`trigger_direction` (`LTE` or `GTE`).

```json
{ "client_order_id": "stop-1", "ticker": "SXF-USCPIYOY-26SEP", "side": "LONG", "action": "SELL",
  "order_type": "STOP_MARKET", "trigger_price_ticks": 420, "count": 5 }
```

The answer is an order with an id starting `trg_` and `status: "TRIGGER_PENDING"`:

```json
{ "order": { "order_id": "trg_9f2c…", "status": "TRIGGER_PENDING", "order_type": "STOP_MARKET",
             "trigger_price_ticks": 420, "trigger_direction": "LTE", "reduce_only": true, "count": 5 },
  "fills": [], "reject_code": "", "reject_reason": "" }
```

Rules:

- **Reduce-only by default.** A trigger protects a position, so it can only reduce one unless you
  send `reduce_only: false`.
- **A trigger already reached is refused** with `400 TRIGGER_ALREADY_CROSSED` (a sell stop above the
  market would fire at once). It fires only when the price moves to it.
- **Limits:** at most 50 pending triggers per account and 20 per market
  (`429 TRIGGER_LIMIT_EXCEEDED`). Per-key limits apply when it is placed and again when it fires.
- **Price source:** the last trade price, checked about twice a second. A trigger crossed while the
  gateway was down fires as soon as it is back. Market triggers use the same protection price as a
  market order, so they cannot sweep the book, but they can fill away from the trigger price in a
  fast or thin market.
- **Firing:** the exchange submits an order with the id `trg-…` and your key's limits. The trigger
  becomes `TRIGGER_FIRED` with `fired_order_id` set. If that order is refused (no funds, position
  limit, exchange paused) the trigger becomes `TRIGGER_REJECTED` with `reject_code`. An empty book or
  a paused exchange is retried for up to 60 seconds first.
- **Ending a trigger:** `expires_at` (optional) makes it `TRIGGER_EXPIRED`. It is cancelled
  (`TRIGGER_CANCELLED`) by `POST /v1/orders/{trg_…}/cancel`, `cancel-all`, `cancel-batch`, the dead
  man's switch, or by its contract leaving `OPEN` (`reject_code: MARKET_NOT_OPEN`). Cancelling a
  trigger never touches your position.

Statuses: `TRIGGER_PENDING`, `TRIGGER_FIRED`, `TRIGGER_CANCELLED`, `TRIGGER_REJECTED`,
`TRIGGER_EXPIRED`. List them with `GET /v1/orders?status=TRIGGER_PENDING` (any of the statuses
works; they do not appear in other order lists), fetch one with `GET /v1/orders/{trg_…}`. The
`orders` WebSocket channel sends an `order_update` for each change, with `trigger_price_ticks` and
`fired_order_id`.

### Dead man's switch

`POST /v1/account/cancel-after` `{ "seconds": 30 }` arms it (1–3600); `0` disarms.
`GET /v1/account/cancel-after` returns `{armed, seconds, cancel_at, armed_at}`. While armed,
every order the user places pushes `cancel_at` out by `seconds` again, and so does calling
the endpoint again; if the deadline passes, all of the user's working orders are cancelled.

The deadline is kept and fired by the order router, next to the orders, so it works even
when the API gateway is down. If the matching engine cannot be reached at that moment the
switch keeps trying every second until every order is off the book.

A second trigger is available on the WebSocket: `{ "op": "cancel_on_disconnect" }` cancels
everything if that connection drops (see WebSocket API).

### API key limits

`POST /v1/account/api-keys` accepts an optional `limits` object and
`PATCH /v1/account/api-keys/{key_id}/limits` `{ "limits": { … } }` replaces it
(`null` removes all limits):

```json
{
  "read_only": false,
  "max_order_notional_micro_usdc": 50000000,
  "max_order_count": 100,
  "max_daily_notional_micro_usdc": 500000000,
  "allowed_tickers": ["SX-FEDDEC-26OCT-H25"],
  "allowed_event_tickers": [],
  "ip_allowlist": ["203.0.113.7"]
}
```

Limits are enforced twice with the same rule: by the gateway (HTTP `403` with
`{"error":{"code":"KEY_LIMIT_EXCEEDED","message":…,"limit":"max_order_count"}}`) and by the
order router (an order response with `reject_code: "KEY_LIMIT_EXCEEDED"`). A key with limits
can only create or patch keys that are at least as restricted; a Bearer session can set any
limits. Order notional is the amount at risk: `price × count` for a buy, `(100 − price) ×
count` for a binary sell, `price × tick value × count` for futures. `ip_allowlist` is matched
against the client address reported by the edge proxy (`X-Forwarded-For`).

### Settlement history

`GET /v1/account/settlements?ticker=&limit=` (`account:read`) lists the caller's payouts,
newest first: `{ticker, event_ticker, outcome_numeric_value, outcome_categorical_value,
winner_payout_per_contract_micro_usdc, position_qty, payout_micro_usdc, status, posted_at}`.

### Several order books in one call

`GET /v1/orderbooks?tickers=SX-A,SX-B&depth=10` (no auth; 1–20 tickers, `depth` 1–100, default 10)
returns `{count, orderbooks:[…], errors:[{ticker, code}]}`. Each entry has the same body as
`GET /v1/markets/{ticker}/orderbook`, in the order requested. A ticker that does not exist is
listed in `errors` with `NOT_FOUND`; one whose book cannot be read with `BOOK_UNAVAILABLE`.

### Activity feed

`GET /v1/account/activity` (`account:read`) is one newest-first feed of everything that
happened on the account.

| Query | Meaning |
|---|---|
| `types` | Comma list of `fill`, `order`, `settlement`, `cash`; default all |
| `from`, `to` | RFC 3339 or unix seconds; `to` is exclusive |
| `ticker` | Only that market (cash movements are then omitted) |
| `limit` | 1–200, default 50 |

Response: `{count, types, activity:[…], next_to}`. Every item has `type`, `id`, `ts`, `ticker`
plus type-specific fields:

| `type` | Fields |
|---|---|
| `fill` | `role` (maker/taker), `order_id`, `side`, `action`, `price_ticks`, `count`, `fee_micro_usdc`, `global_seq` |
| `order` | `status`, `client_order_id`, `side`, `action`, `price_ticks`, `count`, `filled_count`, `cancelled_count`, `expired_count`, `reject_code`, `created_at` — one item per order at its latest update |
| `settlement` | `position_qty`, `payout_micro_usdc`, `status` |
| `cash` | `reason_code`, `direction` (DR/CR), `amount_micro_usdc`, `running_balance_micro_usdc`, `memo` |

To page backwards, pass the returned `next_to` as `to`. `next_to` is `null` on the last page.

### Order expiry (GTD)

An order placed with `expires_at` now leaves the book when that time passes: the router
checks every second, cancels the order in the engine, sets `status: EXPIRED` with
`expired_count` equal to the unfilled remainder, and releases its hold. Subscribers of the
`orders` WebSocket channel receive the `order_update`.

### Account limits

`GET /v1/account/limits` (`account:read`) shows the limits the exchange enforces on your account:

```json
{ "kyc_tier": 0, "max_order_size_micro_usdc": 10000000000, "daily_loss_limit_micro_usdc": 100000000000,
  "per_contract_position_limit": { "SX-FEDDEC-26OCT-H25": 100 }, "updated_at": "…",
  "raise_policy": "limits can only be lowered through the API; the exchange operator raises them" }
```

`PUT /v1/account/limits` (`trading:write`, `Idempotency-Key`) **lowers** them. Send any of
`max_order_size_micro_usdc`, `daily_loss_limit_micro_usdc` and `per_contract_position_limit`
(`{ticker: contracts}`, at most 50 entries):

```json
{ "max_order_size_micro_usdc": 5000000000, "per_contract_position_limit": { "SX-FEDDEC-26OCT-H25": 20 } }
```

The answer is `{ "limits": {…the new limits…}, "changed": [{field, from, to}] }`. The rule is one-way:

- A value **above** the current one is refused with `400 LIMIT_CANNOT_BE_RAISED`, naming the
  `field`, the `current` value and the `requested` one, and **nothing at all is changed** (even if other
  fields in the same request were fine). Only the exchange operator can raise a limit.
- Asking for the current value is allowed and changes nothing (`changed: []`).
- A per-contract limit is compared with what applies now: your own override if you have one,
  otherwise the contract's own `position_limit_per_user`. So it can go below the contract's limit,
  never above it. The ticker must exist.
- Concurrent requests are applied one after another, so two requests can never undo each other.
- Lowering a limit sends a `LIMITS_TIGHTENED` notification.

This is the way to make a bot or agent account stricter: it can always be made safer, never looser.

### Portfolio

`GET /v1/account/portfolio` (`account:read`) is one call for the whole account:

```json
{ "as_of": "…", "user_id": "…",
  "account": { "cash_micro_usdc": …, "held_micro_usdc": …, "equity_micro_usdc": …, "realized_pnl_micro_usdc": …,
               "unrealized_pnl_micro_usdc": …, "open_positions": 2, "open_orders": 3, "limits": {…} },
  "positions": [ { "ticker": "…", "net_qty": 5, "avg_cost_micro_usdc": …, "unrealized_pnl_micro_usdc": … } ],
  "margin": { "total_margin_micro_usdc": …, "savings_micro_usdc": …, "events": […] },
  "margin_unavailable_reason": null,
  "working": { "open_orders": 3, "pending_triggers": 1 } }
```

`account` is exactly what `GET /v1/account/risk` returns. If cross margin cannot be computed, `margin`
is `null` and `margin_unavailable_reason` says why; the rest still answers.

### Notifications

Things that happened to your account that you did not ask for in that moment. They are separate from
order updates (the `orders` channel carries every fill and status change).

| `kind` | When |
|---|---|
| `TRIGGER_FIRED` | a stop or take-profit fired and its order was placed (`data.fired_order_id`) |
| `TRIGGER_REJECTED` | it fired but the order was refused (`data.reject_code`); your position did not change |
| `TRIGGER_EXPIRED`, `TRIGGER_CANCELLED` | it expired, or its market stopped being open |
| `CANCEL_AFTER_FIRED` | the dead man's switch (or cancel-on-disconnect) cancelled your orders |
| `LIMITS_TIGHTENED` | you lowered an account limit (`data.changed`) |
| `API_KEY_CREATED`, `API_KEY_REVOKED` | a key was created or revoked on your account |

- `GET /v1/account/notifications?unread=true&limit=50&before=<id>` (`account:read`), newest first:
  `{count, unread_count, notifications:[{notification_id, kind, title, message, data, created_at,
  read_at}], next_before}`. Pass `next_before` as `before` for the next page.
- `POST /v1/account/notifications/read` with `{"ids":[…]}` (up to 200) or `{"all":true}` →
  `{marked, unread_count}`. Only your own notifications are touched. It is naturally idempotent, so it
  takes no `Idempotency-Key`.
- WebSocket channel `notifications` (authenticated): `{type:"notification", notification_id, kind,
  title, message, data, created_at}` as each one happens. A very large `data` is left out of the push
  and is still in the REST list.
- Read notifications are kept 30 days, everything 180.

### Announcements and contract votes

Platform-wide messages (the Updates and New listings tabs of the bell) and votes on contracts other
traders asked for (the Vote tab). Reading needs no sign-in; signed-in readers also get read flags,
unread counts, their own vote and the vote results. Logged-out readers never see vote counts.

Account notifications for requests and votes (in the list above): `REQUEST_UNDER_REVIEW`,
`REQUEST_IN_VOTE`, `REQUEST_LISTED`, `REQUEST_DECLINED` to the trader who asked, and `POLL_LISTED`
("a contract you voted for is live") to everyone who voted Interested.

- `GET /v1/announcements?category=UPDATE|LISTING|VOTE&limit=50&before=<id>`, newest first:
  `{count, announcements:[{announcement_id, category, severity, title, body, link_kind, link_ref, meta,
  published_at, edited, read}], unread:{updates, listings, votes} | null, next_before}`.
  `severity` is `INFO` or `IMPORTANT`; `link_kind` is `MARKET`, `EVENT`, `SERIES`, `REQUESTS` or `URL`.
  `read` is always `false` and `unread` is `null` when logged out.
- `POST /v1/announcements/read` (`account:read`) with `{"ids":[…]}` (up to 200), `{"all":true}` or
  `{"all":true,"category":"LISTING"}` → `{marked, unread}`. Idempotent; no `Idempotency-Key`.
- `GET /v1/polls?status=open|closed` (open: closing soonest first; closed: the last 30 days) →
  `{count, polls:[poll]}`; `GET /v1/polls/{poll_id}` → `{poll}`. A poll is
  `{poll_id, question, details, kind, category, status, opens_at, closes_at, outcome, listed_ticker,
  my_vote:{choice, size_bucket} | null, results:{interested, not_interested, total,
  sizes:{LT_100, 100_1K, 1K_10K, GT_10K}} | null}`. `results` is filled for every signed-in reader,
  voted or not, and is `null` when logged out.
- `POST /v1/polls/{poll_id}/vote` (`account:read`) with `{"choice":"INTERESTED"|"NOT_INTERESTED",
  "size_bucket":"LT_100"|"100_1K"|"1K_10K"|"GT_10K"}` → `{poll}`. The size is optional and only goes with
  `INTERESTED`. Voting again replaces your vote; sending the same choice without a size keeps the size
  you gave. `DELETE /v1/polls/{poll_id}/vote` takes your vote back → `{poll}`.
- Errors: `404 NOT_FOUND` (no such poll), `409 POLL_CLOSED` (after `closes_at`), `400 INVALID_ARGUMENT`,
  `429 RATE_LIMITED` (30 votes or 60 read-marks a minute per account).
- `GET /v1/announcements/{announcement_id}` → `{announcement}`: one published item (404 otherwise).
- **Languages.** Every read above, and the vote calls, take `?lang=` (a two-letter code; `hi-IN` reads
  as `hi`). Items come back in that language where an approved translation exists, otherwise in English;
  each item says which in its `lang` field. Live messages are always in English: fetch the item again
  with `lang` to show it in another language.
- `REQUEST_MERGED` (account notification): your request was combined with the same request from other
  traders; it follows that request from then on.
- WebSocket channel `announcements` (see below) carries new items and poll changes live.


## WebSocket API

The WebSocket endpoint is:

```text
wss://api.sarvaex.com/ws
```

Local:

```text
ws://localhost:18082/ws
```

Every message is a JSON text frame. Client commands carry an `op` field;
server frames carry a `type` field. The full contract is published as AsyncAPI
in `docs/asyncapi/sarvaex-ws.yaml`, and the **WebSocket Playground** in the
Trading API docs lets you exercise it from the browser.

On connection the server sends:

```json
{ "type": "connected", "service": "gw-ws", "protocol": "sarvaex-ws/1", "authenticated": false }
```

### Authentication

Public market data needs no credential. Private fills need one, provided in
either of two ways:

1. On the HTTP upgrade request (native clients):

   ```http
   Authorization: Bearer <token>
   ```
   or `x-api-key: svx_live_…` (the key must carry the `websocket:read` scope).

2. In-band, after `connected` (the only option from a browser, which cannot set
   upgrade headers):

   ```json
   { "op": "auth", "token": "<jwt>" }
   ```
   or `{ "op": "auth", "api_key": "svx_live_…" }`. The server replies

   ```json
   { "type": "authenticated", "user_id": "alice_1" }
   ```
   or `{ "type": "error", "code": "UNAUTHENTICATED", "message": "…" }`.

### Operations

| `op` | Fields | Reply |
|---|---|---|
| `subscribe` | `channel` (`market` \| `private`), `ticker` | `subscribed` (idempotent; a repeat adds `"already_subscribed": true`) |
| `unsubscribe` | `channel`, `ticker` | `unsubscribed`, or `error NOT_SUBSCRIBED` |
| `auth` | `token` or `api_key` | `authenticated`, or `error UNAUTHENTICATED` |
| `ping` | — | `{ "type": "pong", "ts": "<rfc3339>" }` |
| `cancel_on_disconnect` | `enabled` (default true) | `{ "type": "cancel_on_disconnect", "enabled": true }`; needs authentication. While armed, this connection closing for any reason cancels all of the user's working orders. Send `enabled: false` before closing on purpose |

Channels for `subscribe` / `unsubscribe`:

| `channel` | Auth | `ticker` | Frames |
|---|---|---|---|
| `market` | no | required | `market_book_snapshot`, `market_book_delta`, `market_trade` |
| `private` | yes | required | `private_fill` |
| `orders` | yes | optional (`*` = all) | `order_update` on every change to one of your orders: accepted, partial, filled, cancelled, expired, rejected |
| `ticker` | no | optional (`*` = all) | `ticker` on every trade: last price and rolling 24h volume, trades, high, low, change. A single-ticker subscription starts with the current values |
| `candles` | no | required, plus `interval` (`1m`, `5m`, `15m`, `1h`, `4h`, `1d`; default `1m`) | `candle` after every trade; the finished candle is re-sent with `closed: true` when a new bucket starts |
| `lifecycle` | no | optional (`*` = all) | `market_lifecycle` when a contract changes state (`OPEN` → `CLOSED` → `SETTLED`…) |
| `notifications` | yes | none | `notification` for each account notification as it happens (see Notifications) |
| `announcements` | no | none | `announcement` (published or edited), `announcement_withdrawn`, `poll_opened`, `poll_closed` to everyone; `poll_counts` `{poll_id, interested, not_interested, total}` only after `auth`, at most once every 10 s per poll (see Announcements and contract votes) |
| `exchange` | no | none | `exchange_status` at once with the mode in force, then on every change: `{type, mode, configured_mode, trading_active, in_maintenance, message, maintenance_starts_at, maintenance_ends_at, ts}` |

```json
{ "op": "subscribe", "channel": "orders" }
{ "op": "subscribe", "channel": "candles", "ticker": "SX-FEDDEC-26OCT-H25", "interval": "5m" }
```

```json
{ "type": "order_update", "order_id": "ord_…", "client_order_id": "my-1", "ticker": "SX-…", "status": "PARTIAL", "previous_status": "OPEN", "price_ticks": 51, "count": 10, "filled_count": 4, "remaining_count": 6, "cancelled_count": 0, "expired_count": 0, "avg_fill_price_ticks": 51, "reject_code": "", "updated_at": "2026-11-10T09:10:00.000Z" }
{ "type": "ticker", "ticker": "SX-…", "last_price_ticks": 51, "last_count": 3, "price_change_24h_ticks": 2, "volume_24h": 420, "trades_24h": 37, "high_24h_ticks": 53, "low_24h_ticks": 48, "global_seq": 8202, "ts": "…" }
{ "type": "candle", "ticker": "SX-…", "interval": "1m", "ts": "2026-11-10T09:10:00Z", "open": 51, "high": 53, "low": 51, "close": 52, "volume": 18, "trades": 4, "closed": false }
{ "type": "market_lifecycle", "ticker": "SX-…", "event_ticker": "XEV-…", "old_state": "OPEN", "new_state": "CLOSED", "close_at": "…", "ts": "…" }
```

`orders` and `lifecycle` are driven by database triggers, so they also report orders
expired by the sweeper and contracts closed by an operator. If a connection falls behind,
it receives `{"type":"error","code":"EVENTS_DROPPED","channel":…,"skipped":n}` and should
reconcile over REST. `ticker` statistics are indicative; `GET /v1/markets/{ticker}/stats`
is authoritative. A `candles` subscription counts once per ticker and interval.

Each connection may hold at most `WS_MAX_SUBSCRIPTIONS` subscriptions (default
50); beyond that the server answers `error SUBSCRIPTION_LIMIT`.

Error frames always carry a stable `code` and a human-readable `message`:
`INVALID_MESSAGE`, `UNSUPPORTED_OPERATION`, `CHANNEL_REQUIRED`,
`TICKER_REQUIRED`, `UNKNOWN_CHANNEL`, `INVALID_INTERVAL`, `UNAUTHENTICATED`,
`NOT_SUBSCRIBED`, `SUBSCRIPTION_LIMIT`, `SUBSCRIBE_FAILED`, `EVENTS_DROPPED`,
`NATS_UNAVAILABLE`.

### Subscribe to market data

Client message:

```json
{
  "op": "subscribe",
  "channel": "market",
  "ticker": "SX-FEDDEC-26OCT-H25"
}
```

Acknowledgement:

```json
{
  "type": "subscribed",
  "channel": "market",
  "ticker": "SX-FEDDEC-26OCT-H25"
}
```

The server first sends a snapshot:

```json
{
  "type": "market_book_snapshot",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "seq": 421,
  "book_seq": 421,
  "bids": [{ "price_ticks": 49, "total_qty": 120, "order_count": 8 }],
  "asks": [{ "price_ticks": 51, "total_qty": 96, "order_count": 6 }]
}
```

The market channel also emits anonymised public trades as they arrive:

```json
{
  "type": "market_trade",
  "event_id": "fill-123",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "global_seq": 8201,
  "contract_seq": 421,
  "price_ticks": 51,
  "count": 10,
  "aggressor_side": 1
}
```

Trade events contain no user, order, or hold identifiers. They are ordered by
the matching-engine sequence and share the market subscription with book
events. Clients should use `global_seq` for cross-event ordering and retain
their existing `book_seq` check for book deltas.

It then sends deltas:

```json
{
  "type": "market_book_delta",
  "event_id": "md-123",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "global_seq": 8202,
  "contract_seq": 422,
  "book_seq": 422,
  "book_side": "BID",
  "side": 1,
  "price_ticks": 49,
  "qty_delta": -10,
  "new_total_qty": 110
}
```

`book_seq` is the continuity sequence for this market book. Clients must
apply a delta only when it follows the last applied `book_seq`; `new_total_qty`
is authoritative and `qty_delta` is a consistency check. A zero total removes
the level. On a gap, discard the local book and fetch a fresh REST snapshot
before applying newer deltas.

The market channel emits book snapshots, book deltas, and public trades. The
private channel below emits the authenticated user's own execution events.

### Subscribe to private fills

Client message:

```json
{
  "op": "subscribe",
  "channel": "private",
  "ticker": "SX-FEDDEC-26OCT-H25"
}
```

The server only sends fills involving the authenticated user:

```json
{
  "type": "private_fill",
  "event_id": "fill-123",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "global_seq": 8201,
  "contract_seq": 421,
  "order_id": "ord-123",
  "role": "taker",
  "price_ticks": 51,
  "count": 10,
  "aggressor_side": 1
}
```

Private events redact the counterparty's user and order identifiers.

WebSocket errors use compact messages such as:

```json
{ "type": "error", "code": "UNAUTHENTICATED" }
```

Known codes include `INVALID_MESSAGE`, `CHANNEL_REQUIRED`, `TICKER_REQUIRED`,
`UNAUTHENTICATED`, `SUBSCRIBE_FAILED`, `NATS_UNAVAILABLE`, and
`UNSUPPORTED_OPERATION`.

## Trading Client Rules

1. Fetch the contract before constructing an order and validate its state is
   `OPEN`.
2. Use integer `price_ticks` and `count`; do not send decimal prices.
3. Generate a new `client_order_id` and `Idempotency-Key` per logical action.
4. Treat the response order as authoritative and reconcile later using
   `GET /v1/orders` or `GET /v1/orders/{order_id}`.
5. For market orders, handle `MARKET_NOT_AVAILABLE` and partial IOC fills.
6. Do not assume every accepted order is filled.
7. Apply WebSocket deltas by sequence and recover from gaps with a REST
   snapshot.
8. Use ledger balances and position responses as integers in micro-USDC.
9. Never expose private fill/order fields received from authenticated feeds to
   another user.

## RFQ API

RFQ endpoints use the same authenticated demo/JWT bearer token and require an
`Idempotency-Key` for every mutating request. Prices and quantities are integer
ticks/counts, matching the order API.

Create an RFQ:

```http
POST /v1/rfqs
Authorization: Bearer <token>
Idempotency-Key: rfq-create-123
Content-Type: application/json

{
  "client_rfq_id": "client-rfq-123",
  "ticker": "SX-FEDDEC-26OCT-H25",
  "side": "YES",
  "action": "BUY",
  "requested_count": 20,
  "expires_at": "2026-09-26T12:00:00Z"
}
```

List your own RFQs:

```http
GET /v1/rfqs?role=creator&status=OPEN&ticker=&limit=50&cursor=
```

`role` is `creator` (default: RFQs you created), `maker` (RFQs you have quoted) or `any`. `status` is
one of `OPEN`, `ACCEPTED_PENDING_EXECUTION`, `EXECUTED`, `CANCELLED`, `EXPIRED`, `REJECTED`. Newest
first; `limit` is 1-200 and `next_cursor` (empty on the last page) goes back in as `cursor`. An RFQ is
private to its creator and the makers who quoted it, so there is no list of other people's RFQs.
Answer: `{ "rfqs": [ {rfq_id, client_rfq_id, creator_user_id, ticker, side, action, requested_count,
status, accepted_quote_id, expires_at, created_at, updated_at} ], "next_cursor": "" }`.

Quote workflow:

```http
GET  /v1/rfqs/{rfq_id}
GET  /v1/rfqs/{rfq_id}/quotes?limit=100&cursor={cursor}
POST /v1/rfqs/{rfq_id}/quotes
POST /v1/rfqs/{rfq_id}/quotes/{quote_id}/accept
POST /v1/rfqs/{rfq_id}/quotes/{quote_id}/cancel
POST /v1/rfqs/{rfq_id}/cancel
```

Quote submission body:

```json
{
  "quote_id": "quote-123",
  "bid_price_ticks": 48,
  "offer_price_ticks": 52,
  "available_count": 20,
  "expires_at": "2026-09-26T11:59:00Z"
}
```

Create response `200`:

```json
{
  "rfq": {
    "rfq_id": "rfq-123",
    "client_rfq_id": "client-rfq-123",
    "creator_user_id": "demo-user-1",
    "ticker": "SX-FEDDEC-26OCT-H25",
    "side": "YES",
    "action": "BUY",
    "requested_count": 20,
    "expires_at": "2026-09-26T12:00:00Z",
    "status": "OPEN",
    "accepted_quote_id": "",
    "created_at": "2026-09-26T11:55:00Z",
    "updated_at": "2026-09-26T11:55:00Z"
  }
}
```

`GET /v1/rfqs/{rfq_id}` returns the RFQ object directly. `GET
/v1/rfqs/{rfq_id}/quotes` returns an object with `quotes` and `next_cursor`.
Both reads remain private to the RFQ participants.

Submit quote response `200`:

```json
{
  "quote": {
    "quote_id": "quote-123",
    "rfq_id": "rfq-123",
    "maker_user_id": "demo-maker-1",
    "bid_price_ticks": 48,
    "offer_price_ticks": 52,
    "available_count": 20,
    "expires_at": "2026-09-26T11:59:00Z",
    "status": "PENDING",
    "created_at": "2026-09-26T11:56:00Z",
    "updated_at": "2026-09-26T11:56:00Z"
  }
}
```

Cancel an RFQ or quote:

```http
POST /v1/rfqs/{rfq_id}/cancel
POST /v1/rfqs/{rfq_id}/quotes/{quote_id}/cancel
Authorization: Bearer <token>
Idempotency-Key: rfq-cancel-123
Content-Type: application/json

{}
```

The first route returns `{ "rfq": { ... } }`; the second returns
`{ "quote": { ... } }`, each with its updated terminal status.

Accept a quote:

```http
POST /v1/rfqs/{rfq_id}/quotes/{quote_id}/accept
Authorization: Bearer <token>
Idempotency-Key: rfq-accept-123
Content-Type: application/json

{}
```

Response `200`:

```json
{
  "rfq": {
    "rfq_id": "rfq-123",
    "accepted_quote_id": "quote-123",
    "status": "ACCEPTED_PENDING_EXECUTION"
  },
  "execution_pending": true
}
```

RFQ status values are `OPEN`, `ACCEPTED_PENDING_EXECUTION`, `EXECUTED`,
`CANCELLED`, `EXPIRED`, and `REJECTED`. Quote status values are `PENDING`,
`ACCEPTED`, `REJECTED`, `CANCELLED`, and `EXPIRED`.

Accepting a quote atomically selects one quote and cancels the remaining
pending quotes. The initial implementation returns
`RFQ_STATUS_ACCEPTED_PENDING_EXECUTION`; it deliberately does not create a
fill outside me-core. RFQ execution is complete only after the future me-core
execution bridge submits the corresponding sequenced order flow and the RFQ
state is advanced to `EXECUTED`.

## Deferred API Work

The following are intentionally not public REST endpoints yet:

- Order amendment (`AmendOrder` exists only in the internal protobuf service).
- Password reset and external identity-provider login.
- Production deposits and withdrawals.
- Oracle submission, resolution approval, and settlement administration.
- Arbitrary historical candles; charts currently derive from fills.
- A public event replay endpoint; replay is handled by snapshot plus sequence
  recovery and internal event retention.

These additions require their own authorization, idempotency, audit, and
rate-limit contracts before being exposed to third-party clients.
