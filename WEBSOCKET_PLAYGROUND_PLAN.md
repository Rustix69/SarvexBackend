# WebSocket Playground — Implementation Plan (SarvaEX)

Status legend: ✅ done in this change · ⬜ follow-up

## 1. What the codebase actually has (answers to spec §8)

| # | Question | Finding (file) |
|---|---|---|
| 1 | Real WS URLs | Production `wss://api.sarvaex.com/ws`; docker-compose `ws://localhost:18082/ws`. The frontend derives it from `VITE_API_BASE_URL` (`App.jsx` → `WS_BASE`). **There is no testnet.** Production carries demo accounts (`POST /v1/demo/deposits/credit`), so "Production" and "Local (docker)" are the two servers. |
| 2 | AsyncAPI file | None existed. Added `docs/asyncapi/sarvaex-ws.yaml` (AsyncAPI 3.0.0) as the single source of truth. |
| 3 | Channels and `op` values | One socket, one logical channel. Client commands are `{op, channel, ticker}`; before this change the only op was `subscribe` with `channel` ∈ {`market`, `private`} and a required `ticker`. Unknown ops → `error UNSUPPORTED_OPERATION`. No unsubscribe, no ping op (`gw-ws/src/main.rs`). |
| 4 | Authentication | Only on the HTTP upgrade: `Authorization: Bearer <jwt>` or `x-api-key` with scope `websocket:read` (`authenticated_user`). **Browsers cannot set upgrade headers**, so a playground cannot use private channels without a backend change → added an in-band `auth` op (§3). |
| 5 | Reply shapes | `connected` → `{type:"connected",service:"gw-ws"}`; `subscribed` → `{type,channel,ticker}`; market stream: `market_book_snapshot` (`seq`, `book_seq`, `bids[]`, `asks[]` of `{price_ticks,total_qty,order_count}`), `market_book_delta` (`book_side` BID/ASK, `book_seq`, `price_ticks`, `qty_delta`, `new_total_qty`, `new_order_count`), `market_trade` (`price_ticks`, `count`, `aggressor_side`); private: `private_fill` (`order_id`, `role`, …). Deltas are sequenced by `book_seq` (snapshot then deltas; apply only when `book_seq == last + 1`). Errors: `{type:"error",code}` with codes `NATS_UNAVAILABLE INVALID_MESSAGE CHANNEL_REQUIRED TICKER_REQUIRED UNAUTHENTICATED SUBSCRIBE_FAILED UNSUPPORTED_OPERATION`. |
| 6 | Limits | None enforced per connection today. Added `WS_MAX_SUBSCRIPTIONS` (default 50) → `error SUBSCRIPTION_LIMIT`. The REST limiter (1200 r/min) is unrelated. |
| 7 | Docs framework | The API docs are an in-app React page, `frontend/src/TradingApiPage.jsx` (React 19, Vite, lucide-react, hand-written CSS in `App.css` under `.api-docs-*` with `--api-*` variables, dark-only theme). Layout = sidebar tree · reference pane · console pane. No docs generator. The playground becomes a view inside that page. |

## 2. Design

```
docs/asyncapi/sarvaex-ws.yaml  ──(npm run gen:ws-spec)──►  frontend/src/ws/spec.generated.json
                                                                        │
            ┌───────────────────────────────────────────────────────────┤
            ▼                                                           ▼
  WebSocketReference.jsx (generated reference page)      WebSocketPlayground.jsx
                                                                        │ useWsPlayground()  ──► native WebSocket ──► gw-ws
```

- **Spec-driven.** Servers, the channel, every send/receive message, its JSON-Schema payload, enums, required flags, descriptions and examples come from the AsyncAPI file. Nothing message-specific is hard-coded in the UI; adding a message = editing YAML and regenerating.
- **Direct browser connection**, no proxy. Public market data needs no credential.
- **Auth in-band.** The playground reuses the docs console credential (Bearer JWT from the logged-in session, or an API key the user pastes) and sends `{"op":"auth", …}` right after `connected`. Secrets stay in component state; they are never written to the spec, the log, or local storage (the log redacts `token`/`api_key` fields).
- **Safety.** Private channels are read-only (fills only; the WS gateway has no order commands), so the "sandbox by default" requirement reduces to: no credential is sent unless the user explicitly ticks "Authenticate".
- **Same look.** All new UI uses the existing `.api-docs-page` variables, type scale and the `api-method.ws` purple badge.

## 3. Backend changes — `services/gw-ws` ✅

Backward compatible: existing clients that only send `subscribe` see identical behaviour plus two extra fields on `connected`.

| Change | Wire | Why |
|---|---|---|
| In-band authentication | `→ {"op":"auth","token":"<jwt>"}` or `{"op":"auth","api_key":"svx_live_…"}` · `← {"type":"authenticated","user_id":"…"}` or `error UNAUTHENTICATED` | Browsers cannot set upgrade headers. Same verification path as the header (`Authenticator::verify_authorization`, API key hash + `websocket:read` scope). |
| Unsubscribe | `→ {"op":"unsubscribe","channel":"market","ticker":"…"}` · `← {"type":"unsubscribed",…}` or `error NOT_SUBSCRIBED` | Playground needs to stop a feed without reconnecting. |
| Ping | `→ {"op":"ping"}` · `← {"type":"pong","ts":"<rfc3339>"}` | Connectivity check from the UI and bots. |
| Idempotent subscribe | second identical `subscribe` → `subscribed` again, no duplicate task | Avoids doubled feeds when a user clicks twice. |
| Subscription cap | `WS_MAX_SUBSCRIPTIONS` (default 50) → `error SUBSCRIPTION_LIMIT` | Protects the gateway from runaway clients. |
| Error detail | every `error` also carries a human `message` | Playground shows it inline. |
| Hello | `connected` gains `"protocol":"sarvaex-ws/1"` and `"authenticated":bool` | Lets the UI show auth state before the user acts. |

Implementation notes
- `ClientCommand` gains `token`, `api_key` (`Option<String>`).
- Subscriptions move from `Vec<JoinHandle>` to `HashMap<String, JoinHandle>` keyed `"{channel}:{ticker}"` (lower-cased channel), so unsubscribe can abort exactly one task.
- `authenticated_user` is split into `verify_bearer` and `verify_api_key` so both the header path and the `auth` op share them.
- Unit tests cover command parsing, subscription keys, error envelopes and the auth-op routing.
- Docs: `API.md` WebSocket section and the three WS guide entries in `TradingApiPage.jsx` describe the new ops.

Deployment: redeploy `gw-ws` only (`docker compose up -d --build gw-ws`). No DB migration.

## 4. Frontend changes — `frontend/` ✅

| File | Role |
|---|---|
| `docs/asyncapi/sarvaex-ws.yaml` | AsyncAPI 3.0 source of truth: 2 servers, 1 channel, 6 send messages, 9 receive messages, examples. |
| `frontend/scripts/gen-ws-spec.mjs` | Resolves `$ref`s and emits `src/ws/spec.generated.json` (committed, so Vercel needs no extra step). `npm run gen:ws-spec`. |
| `frontend/scripts/mock-ws-gateway.mjs` | Standalone Node mock of `gw-ws` speaking `sarvaex-ws/1` on `ws://localhost:18082/ws` (the spec's "Local" server) with streaming deltas, so the playground can be developed without Postgres/NATS/me-core. `npm run mock:ws`; auth with `api_key` `svx_live_mock` or a token starting with `mock.`. |
| `frontend/src/ws/specModel.js` | Pure helpers: servers, send/receive catalog, field rules (enum→select, string→input, integer→number, boolean→toggle, object→JSON textarea), single-option pre-select, required validation, payload building (drops empty optionals, casts numbers/booleans), redaction. Unit-tested with `node:test`. |
| `frontend/src/ws/useWsPlayground.js` | Hook: `disconnected/connecting/connected/error` state machine, log capped at 500 with per-entry `id/direction/at/raw/json/expanded`, `send()`, auto-auth after `connected`, cleanup on unmount and `beforeunload`. |
| `frontend/src/ws/WebSocketPlayground.jsx` | Header (server select + `WSS` badge, split URL, Connect/Disconnect), Send panel (accordion of send messages with schema forms and "show N properties"), Messages panel (catalog when disconnected; live log with CONNECTED pill, Clear, auto-scroll-unless-scrolled, click-to-expand highlighted JSON). |
| `frontend/src/ws/WebSocketReference.jsx` | Reference page rendered from the same spec: servers, flow, every message with fields and example. |
| `frontend/src/ws/JsonView.jsx` | Dependency-free JSON syntax highlighter. |
| `frontend/src/TradingApiPage.jsx` | New sidebar group **WebSocket**: `WebSocket Playground` (`WSS` badge) and `WebSocket Reference`; the old mini console is replaced by an "Open the Playground" shortcut; guides updated for `auth`/`unsubscribe`/`ping`. |
| `frontend/src/App.css` | `.ws-pg-*` styles on the `--api-*` palette, responsive at 980px/680px. |

State model and connection logic follow spec §6.2–6.3 exactly; the only addition is the `authenticate` flag and the auto-sent `auth` op.

## 5. Acceptance checklist (spec §7) — status

- [x] Sidebar link **WebSocket Playground** opens the page (and `WebSocket Reference`).
- [x] Servers, URL, channel and messages come from `spec.generated.json`, generated from the AsyncAPI file.
- [x] Connect opens a socket; CONNECTED pill; button becomes Disconnect.
- [x] The server's `connected` message is the first log entry.
- [x] Every send message is an accordion item with description, type tags, required badges and inputs.
- [x] Subscribing to `market` logs the outgoing message, `subscribed`, then the snapshot and deltas.
- [x] Snapshot replies show bids/asks (expanded JSON view).
- [x] Click a log entry to expand/collapse formatted JSON.
- [x] Send disabled while disconnected or when a required field is empty (inline error).
- [x] Connection failure, invalid JSON from the server, and server-side close are surfaced in the status pill and log.
- [x] Clear empties the log; Disconnect closes; unmount/`beforeunload` close.
- [x] Private channel: in-band `auth` with the session token or a pasted key; nothing stored; redacted in the log.
- [ ] Light mode — the docs page is dark-only today (`:root { color-scheme: dark }`); the playground inherits that. Revisit if the site gains a light theme.

## 6. Verification done here

- `cargo check -p gw-ws --tests` — compiles with zero warnings; `cargo test -p gw-ws` — 8/8 (4 new: command parsing for all ops, subscription keys, error envelopes, subscription-cap default).
- `node --test src/ws/specModel.test.js` — 6/6 (field rules, single-option pre-select, required validation, auth one-of rule, payload casting, redaction, log cap). Note: `src/futures.test.js` has one pre-existing failure unrelated to this change.
- `npx eslint src/ws src/TradingApiPage.jsx` — clean (pre-existing `App.jsx` lint errors untouched).
- `npx vite build` — succeeds (App chunk +~25 KB gzip).
- End-to-end over a real WebSocket against `npm run mock:ws`, sending payloads built by `specModel.buildPayload` from the generated spec: `connected → pong → error UNAUTHENTICATED → authenticated → subscribed → private_fill → subscribed → market_book_snapshot → subscribed(already) → unsubscribed → error NOT_SUBSCRIBED → error INVALID_MESSAGE`, with `market_book_delta`/`market_trade` frames streaming once per second while subscribed.

## 6a. Local development loop

```bash
cd frontend
npm install
npm run mock:ws            # terminal 1 — fake gateway on ws://localhost:18082/ws
npm run dev                # terminal 2 — open /trading-api → WebSocket Playground, pick "Local (docker compose)"
```
Against the real stack use `docker compose -f services/docker-compose.yml up -d` instead of the mock; the "Local" server points at the same port.

## 6b. Deployment order

1. Deploy `gw-ws` (`docker compose up -d --build gw-ws`). Existing clients are unaffected; `connected` gains two fields.
2. Deploy the frontend. Until step 1 is live, `auth`/`unsubscribe`/`ping` return `UNSUPPORTED_OPERATION` in the playground log — public `market` subscribe works against either version.
3. Smoke test on `/trading-api → WebSocket Playground`: Connect (first row shows `"protocol":"sarvaex-ws/1"`), `ping`, `market` subscribe/unsubscribe/unsubscribe-again, tick *Authenticate on connect* while logged in → `authenticated`, `private` subscribe, Disconnect.

## 7. Follow-ups ⬜

- Add `ws` origin allow-list in gw-ws if the public endpoint should only serve the docs site and known apps.
- Emit `message_id` per subscription in gw-ws (spec §4 recommendation) — today `book_seq`/`global_seq` serve that purpose for market data; private fills rely on `global_seq`.
- Per-connection rate limit on commands (e.g. 20/s) alongside the subscription cap.
- Publish `docs/asyncapi/sarvaex-ws.yaml` alongside the REST docs for SDK generation.
