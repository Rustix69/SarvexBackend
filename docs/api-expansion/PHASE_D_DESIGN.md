# Phase D: agent safety and portfolio

Status: server side built; clients and docs follow. Five small features, each answering "what does
a program (often an AI agent) need so that it can run unattended without surprises?"

## D1. `X-RateLimit-*` headers

Every response to a rate-limited caller carries:

| Header | Meaning |
|---|---|
| `X-RateLimit-Limit` | units allowed per minute in the bucket this request used |
| `X-RateLimit-Remaining` | units left in the current window (never below 0) |
| `X-RateLimit-Reset` | whole seconds until the window resets |
| `X-RateLimit-Bucket` | `read` or `write`: the two budgets are separate |

`Retry-After` still comes with a `429`. `Remaining` is read **after** the handler runs, so a batch
that charged one unit per order is already counted. Internal callers (the bots) are exempt and get
no headers. The limiter is per gateway process and fixed-window, as before; the headers only report it.

## D2. Account limits that can only be tightened

`GET /v1/account/limits` (scope `account:read`) and `PUT /v1/account/limits` (`trading:write`,
`Idempotency-Key`). The fields are the ones risk-svc already enforces: `max_order_size_micro_usdc`,
`daily_loss_limit_micro_usdc` and `per_contract_position_limit` (ticker to contracts).

**Decision: a request that would raise any limit is refused, not silently clamped.** The answer is
`400 LIMIT_CANNOT_BE_RAISED` naming the field, its current value and the requested one, and nothing is
changed. Asking for the current value is a no-op. An agent (or a person) can always make an account
safer; only the exchange operator can make it looser.

**Decision: the gateway does the update itself, in one transaction, instead of calling risk-svc's
`UpdateUserLimits`.** That RPC replaces the whole limits row and deletes and re-inserts every
per-contract limit. Reading the limits, checking, and writing them back would race: two tightenings at
once could overwrite each other and loosen something. Here the user's limits row is locked
(`SELECT ... FOR UPDATE`) for the whole check-and-write, so concurrent requests queue and each sees the
previous result. risk-svc reads limits from the database on every check with no cache, so the change
takes effect immediately.

A per-contract limit is compared with what is in force now: the account's own override if it has one,
otherwise the contract's own `position_limit_per_user`. So it can go below the contract's limit, never
above. At most 50 per-contract entries per request; the ticker must exist.

## D3. Portfolio

`GET /v1/account/portfolio` (`account:read`): one call for the account block (identical to
`GET /v1/account/risk`: cash, held, equity, cost, realised and unrealised P&L, limits), the open
positions, cross margin per event, and the working counts (open orders, pending triggers). The risk
computation was moved into a function both endpoints call, so they cannot drift. Margin is optional
detail: if it cannot be computed the rest still answers, with `margin_unavailable_reason`.

Not built: a history of equity snapshots over time. It needs a periodic job that records equity per
active account; today's endpoint is the current state only.

## D4. Notifications

Things that happened to an account that it did not ask for in that moment. Stored in
`gateway.notifications` (migration 000028):

| `kind` | Written by |
|---|---|
| `TRIGGER_FIRED`, `TRIGGER_REJECTED`, `TRIGGER_EXPIRED`, `TRIGGER_CANCELLED` (market no longer open) | the trigger engine |
| `CANCEL_AFTER_FIRED` | the order router, when a dead man's switch cancels orders |
| `LIMITS_TIGHTENED` | `PUT /v1/account/limits` |
| `API_KEY_CREATED`, `API_KEY_REVOKED` | key create and revoke |

Fills and order updates are **not** notifications: the `orders` channel already carries them.

- `GET /v1/account/notifications?unread=&limit=&before=` (newest first, `unread_count`, `next_before`).
- `POST /v1/account/notifications/read` with `{ids:[..]}` or `{all:true}`. Marking read is naturally
  idempotent, so it takes no `Idempotency-Key`. Only the caller's own rows are touched.
- WebSocket channel `notifications` (authenticated), fed by a database trigger like `orders`. A payload
  over 4000 bytes of `data` is left out of the push (Postgres caps a NOTIFY at 8000 bytes); the REST list
  still has it.
- Retention: read notifications 30 days, anything 180 days; pruned hourly by the gateway.
- Writing a notification never fails the action that caused it (best effort, logged).

Not built: notifications for settlement payouts, deposits and margin warnings.

## D5. RFQ listing

`GET /v1/rfqs?role=creator|maker|any&status=&ticker=&limit=&cursor=` (new `ListRfqs` RPC in rfq-svc).
`creator` (default) lists the RFQs you created, `maker` the ones you have quoted, `any` both; newest
first, keyset-paged.

**Decision: no public feed of open RFQs.** An RFQ is private to its creator (and the makers who quote
it), exactly as `GET /v1/rfqs/{id}` already is. Letting every account browse everyone's open RFQs is a
product decision (who counts as a maker, what is exposed) and is left for a separate decision.

## Left for later

- Equity snapshot history (D3), more notification kinds (D4), a maker-facing open-RFQ feed (D5).
- Per-key rate limits distinct from per-account ones.
