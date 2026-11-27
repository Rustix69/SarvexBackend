# SarvaEX Admin Panel — Implementation Plan

Status: proposal for implementation
Audience: backend + frontend developers working on `SarvexBackend`
Scope: a separate admin service (`services/admin-svc`), a separate admin web app (`admin/`), small additions to `gw-rest` and the public `frontend/`, and new database migrations.

---

## Contents

1. [How to use this document](#1-how-to-use-this-document)
2. [What exists today (codebase findings)](#2-what-exists-today-codebase-findings)
3. [Target architecture](#3-target-architecture)
4. [Conventions every step must follow](#4-conventions-every-step-must-follow)
5. [Phase overview](#5-phase-overview)
6. [Phase 0 — Foundation](#phase-0--foundation)
7. [Phase 1 — Start tracking now](#phase-1--start-tracking-now)
8. [Phase 2 — See everything (read-only)](#phase-2--see-everything-read-only)
9. [Phase 3 — Contracts on autopilot](#phase-3--contracts-on-autopilot)
10. [Phase 4 — Act on users and the exchange](#phase-4--act-on-users-and-the-exchange)
11. [Phase 5 — Resolution and settlement](#phase-5--resolution-and-settlement)
12. [Phase 6 — Money integrity and risk](#phase-6--money-integrity-and-risk)
13. [Phase 7 — Alerts and reports](#phase-7--alerts-and-reports)
14. [Phase 8 — Surveillance and compliance](#phase-8--surveillance-and-compliance)
15. [Phase 9 — Growth and market quality](#phase-9--growth-and-market-quality)
16. [Phase 10 — Operator usability and environment controls](#phase-10--operator-usability-and-environment-controls)
17. [Testing, deployment and operations](#17-testing-deployment-and-operations)
18. [Open decisions](#18-open-decisions)
19. [Appendices](#19-appendices)

---

## 1. How to use this document

- Work phase by phase. Inside a phase, steps are numbered in the order they should be built; a step lists what it depends on.
- Every step has: **Goal**, **Backend**, **Data**, **API**, **UI**, **Acceptance criteria**, and an **Effort** estimate (S ≈ 1–2 dev-days, M ≈ 3–5, L ≈ 6–10, XL > 10).
- A phase is "done" only when all its acceptance criteria pass and its endpoints are covered by tests (see section 17).
- Anything marked **(exists)** reads data the platform already stores. Anything marked **(new tracking)** needs new code that starts recording data; ship those early so history accumulates.
- Read before touching backend behaviour: `agent.md`, `services/README.md`, `services/SECURITY_AND_OPERATIONS.md`, `planning.md`.

---

## 2. What exists today (codebase findings)

### 2.1 Services and data

| Area | Where | Notes for the admin panel |
|---|---|---|
| REST gateway | `services/gw-rest` (Axum, port 18080) | Public + trader APIs. No admin endpoints. Auth via `sarvex-auth` (JWT HS256 or `X-API-Key`). |
| WebSocket gateway | `services/gw-ws` | LISTENs on Postgres channels `order_events`, `market_lifecycle`, `exchange_status`. |
| Admin service | `services/admin-svc` | **Stub only** (health endpoint). Not in `docker-compose.yml`. This is where the admin backend goes. |
| Audit service | `services/audit-svc` | Stub only. |
| Refdata | `services/refdata-svc` | gRPC `GetContract`, `ListContracts`, `ListEvents`, `TransitionState` (works), `UpsertContract` (**returns unimplemented**). Runs a close reconciler that records `close_global_seq` for CLOSED/RESOLVING contracts. |
| Order router | `services/order-router` | Creates the matching-engine book lazily on the first order (`AddBook`), so a new OPEN row in `refdata.contracts` is tradable without extra steps. Reloads `orders.exchange_status_now` every second. |
| Ledger | `services/ledger-svc` | gRPC `AdminCreditDeposit` exists. Ledger is append-only and balanced (DB triggers). |
| Oracle | `services/oracle-svc` | gRPC `AdminForceResolution`, `ProposeResolution`, `FinalizeResolution`, `GetResolution`. |
| Settlement | `services/settlement-svc` | gRPC `SettleContract` (ISOLATED events), `SettleEvent` (PORTFOLIO events). Requires contract CLOSED/RESOLVING with a close sequence and a FINALIZED resolution. |
| Trade bots | `services/trade-bots` | Users `u_bot_001..050`. |
| Migrations | `services/migrations/*.sql`, run by `migrations/run.sh` | 27 migrations + seeds. Seeds re-upsert the catalog on every start (only seeded tickers). |
| Contract catalog | `Contracts.xlsx` → `services/seeds/000004_contract_catalog.sql` | Converted by hand. 76 contracts, all OPEN, series `XLSX-STANDARD` / `XLSX-REGIONAL`. |

### 2.2 Key tables (by schema)

- `refdata`: `series`, `events` (incl. `margin_model`, `trading_halted`, outcome grid), `contracts` (incl. `settlement_rule` JSONB, `payoff_rule`, scaling fields), `contract_state_history`, `market_requests`.
- `orders`: `orders`, `fills`, `fill_postings`, `fill_fees`, `fill_posting_outbox`, `execution_event_outbox`, `maker_incentives`, `key_daily_usage`, `exchange_status` (+ view `exchange_status_now`), `cancel_after`, `trigger_orders`.
- `ledger`: `accounts`, `transactions`, `entries`, `holds`, `hold_operations`, `ledger_event_outbox`, view `user_balances`.
- `position`: `positions`, `applied_fills`, `consumer_offsets`.
- `risk`: `user_limits`, `contract_position_limits`, `working_orders_summary`, `margin_positions`, `margin_orders`, `event_margin`, `margin_journal`, `applied_fills`, `margin_shadow_log`.
- `oracle`: `attestations`, `resolutions`, `oracle_keys`.
- `settlement`: `settlements`, `settlement_payouts`, `event_settlements`, `event_settlement_lines`, `event_settlement_positions`.
- `auth`: `users`, `credentials`, `api_keys`, `audit_events`.
- `rfq`: `requests`, `quotes`.
- `gateway`: `idempotency_records`.

### 2.3 Gaps the plan must close

1. **No way to create contracts** except editing the seed SQL by hand.
2. **Nothing closes contracts at `close_at`.** All demo contracts are past their close date and still OPEN on purpose. Any auto-close must be opt-in.
3. **Usage is barely tracked.** Only `USER_REGISTERED` is written to `auth.audit_events`. No logins, no request counts, no IP/country.
4. **Suspension is not immediate.** `login` refuses non-ACTIVE users, but existing JWTs keep working until expiry, and API keys are cached in memory in gw-rest (`load_api_keys` at startup) so a revoked key keeps working until restart.
5. **JWT `role` claim is never checked.** Do not reuse trader JWTs for admin access.
6. **Fees can only change by env var + redeploy** (`crates/sarvex-domain/src/fees.rs`).
7. **Futures rows in the workbook describe bands and multipliers only in prose** (e.g. "band ±10%"). Import can fully derive binaries but must ask the operator for futures numbers.

### 2.4 Invariants the admin panel must never break

- Ledger is the balance authority. **Never write `ledger.entries` directly**; use ledger-svc gRPC.
- `ledger.entries` and `admin.audit_log` are append-only.
- Contract state changes go through refdata `TransitionState` (it records history, checks PORTFOLIO listing rules, and records the close sequence).
- Resolutions go through oracle-svc; settlements through settlement-svc.
- `refdata.events.margin_model` is immutable once the event has orders (DB trigger).
- Scalar contracts must satisfy `contracts_scalar_scaling_check`: `divider > 0`, `multiplier_micro_per_display_unit > 0`, `tick_value_micro > 0`.
- Exchange mode is changed by updating `orders.exchange_status` (single row, `id = TRUE`); order-router picks it up within 1 s.
- Do not reintroduce Kairos/Kalshi branding in any user-facing text.

---

## 3. Target architecture

```
                         ┌──────────────────────────┐
  Operators ──HTTPS──▶   │  admin/  (React + Vite)  │  admin.sarvaex.com (separate deploy,
                         └────────────┬─────────────┘   behind VPN or IP allow-list)
                                      │ /admin/v1/* (Bearer admin JWT)
                         ┌────────────▼─────────────┐
                         │  admin-svc (Rust, Axum)  │  HTTP :8090  (host 18070)
                         │  - reads: Postgres (SQL) │
                         │  - writes: gRPC to owning│
                         │    services + admin.*    │
                         │  - background jobs:      │
                         │    scheduler, checks,    │
                         │    alerts, snapshots     │
                         └──┬───────┬───────┬───────┘
             gRPC           │       │       │  SQL
   ┌────────────┬───────────┘       │       └──────────────┐
   ▼            ▼                   ▼                      ▼
refdata-svc  ledger-svc   oracle-svc / settlement-svc   PostgreSQL (all schemas,
(Transition  (AdminCredit (ForceResolution, Settle)      admin.* owned by admin-svc)
 State)       Deposit)

gw-rest  ──(new: admin_sync module)──▶ admin.user_usage_daily, auth.audit_events (logins),
                                       in-memory blocked-user set + revoked-key refresh
frontend ──(new: tracking beacon)───▶ gw-rest POST /v1/telemetry ─▶ admin.web_events
```

### 3.1 Decisions

| Decision | Choice | Why |
|---|---|---|
| Admin backend | Fill in existing `services/admin-svc` | Already in the workspace; keeps Rust/Axum/SQLx conventions. |
| Reads | Direct SQL from admin-svc | Analytics need joins across schemas; no service exposes them. Use `json_agg` to return JSON straight from Postgres and keep Rust thin. |
| Writes | gRPC to the owning service wherever one exists | Preserves invariants (section 2.4). Direct SQL only for `admin.*`, `refdata` inserts of new contracts, `auth.users.status`, `auth.api_keys.revoked_at`, `risk.user_limits`, `orders.exchange_status`, `refdata.market_requests`. |
| Admin auth | Own table `admin.operators` + own secret `ADMIN_JWT_SECRET` | Trader JWT `role` is never checked; keep trader and operator identities separate. |
| Frontend | New app in `admin/` (React 19 + Vite, same versions as `frontend/`) | Separate deployment and access policy from the public site. |
| Charts | `recharts` | Simple, React-native. |
| Tables | Own lightweight table component (sort, paginate, column picker, CSV export) | Reused by every screen. |
| Workbook parsing | Server side with Rust crate `calamine` | One source of truth for workbook mapping; avoids the vulnerable npm `xlsx` package. |
| Background jobs | `tokio::spawn` loops inside admin-svc, each guarded by a Postgres advisory lock | Safe to run more than one admin-svc replica. |

### 3.2 admin-svc module layout

```
services/admin-svc/
  Cargo.toml
  src/
    main.rs            config, AppState, router, job spawning, bootstrap owner
    error.rs           ApiError -> JSON {error:{code,message}}, From<sqlx::Error>, From<tonic::Status>
    auth.rs            login, JWT issue/verify, Operator extractor, role guards, lockout
    audit.rs           audit(op, action, target_type, target_id, detail)
    sql.rs             shared SQL fragments (notional, user legs, time windows)
    overview.rs        command center, health
    analytics.rs       timeseries, breakdowns, tops, heatmap, cohorts, funnel
    users.rs           directory, profile, actions
    contracts.rs       catalog, detail, lifecycle, halt
    builder.rs         ContractDraft validation + insert (shared by all listing paths)
    import.rs          workbook parse + preview + commit
    listing.rs         templates, expansion, scheduler, runs
    requests.rs        market requests
    settlement.rs      resolution queue, preview, approvals, settle, disputes
    ledger.rs          ledger browser, integrity checks
    risk.rs            exposures, limits, shadow log
    ops.rs             exchange controls, outboxes, orders/fills explorer
    alerts.rs          rules, evaluation loop, delivery
    surveillance.rs    detectors, cases, replay
    jobs.rs            advisory-lock helper, job runner
```

### 3.3 Environment variables (admin-svc)

| Variable | Default | Purpose |
|---|---|---|
| `POSTGRES_URL` / `DATABASE_URL` | — | Same as other services (`sarvex-db::connect`). |
| `HTTP_PORT` | `8090` | |
| `ADMIN_JWT_SECRET` | — (required, ≥ 32 bytes) | Signs operator sessions. Must differ from `JWT_SECRET`. |
| `ADMIN_JWT_TTL_SECONDS` | `28800` (8 h) | |
| `ADMIN_BOOTSTRAP_EMAIL` / `ADMIN_BOOTSTRAP_PASSWORD` | — | Creates the first OWNER only when `admin.operators` is empty. |
| `ADMIN_CORS_ORIGINS` | `http://localhost:5174` | Comma-separated. Never `*` in production. |
| `REFDATA_ADDR`, `LEDGER_ADDR`, `ORACLE_ADDR`, `SETTLEMENT_ADDR`, `ME_CORE_ADDR` | compose hostnames | gRPC targets. |
| `GW_REST_URL` | `http://gw-rest:18080` | For health probes. |
| `LISTING_SCHEDULER_INTERVAL_SECS` | `60` | |
| `INTEGRITY_CHECK_INTERVAL_SECS` | `300` | |
| `BOOK_SNAPSHOT_INTERVAL_SECS` | `60` | |
| `ALERT_EVAL_INTERVAL_SECS` | `60` | |
| `SLACK_WEBHOOK_URL`, `SMTP_*` | empty | Alert delivery (Phase 7). |

---

## 4. Conventions every step must follow

### 4.1 API

- Base path `/admin/v1`. JSON only. `snake_case` fields.
- Errors: `{"error":{"code":"INVALID_ARGUMENT","message":"close_at must be after open_at"}}` with codes `UNAUTHENTICATED`, `PERMISSION_DENIED`, `NOT_FOUND`, `INVALID_ARGUMENT`, `CONFLICT`, `FAILED_PRECONDITION`, `UPSTREAM_ERROR`, `INTERNAL`.
- List endpoints: `?limit=` (default 50, max 500), `?offset=` or `?cursor=`, `?sort=field&dir=asc|desc` (whitelisted fields only — never interpolate user input into SQL), filters as query params. Response `{ "items": [...], "total": n, "next_cursor": "..." }`.
- Every list endpoint supports `?format=csv` (streams CSV with the same filters).
- Time params are RFC 3339 UTC. Day buckets are UTC days.
- Mutations accept an optional `Idempotency-Key` header; required for money-moving calls (credits, settlements).

### 4.2 Money and units

- Store and return integers in **micro-USDC** (`*_micro_usdc`). The UI divides by 1,000,000.
- Price ticks: binaries are cents (1–99, payout 100 ticks = 1 USDC); futures use `divider` / `settlement_rule.encoding` for display.
- **Traded notional** (use one shared SQL fragment, mirrors `sarvex_domain::fees::trade_notional_micro`):
  ```sql
  CASE WHEN c.kind = 'BINARY' THEN f.price_ticks::numeric * f.count * 10000
       ELSE f.price_ticks::numeric * f.count * c.tick_value_micro END
  ```
- **Fees**: `orders.fills.maker_fee_micro_usdc + taker_fee_micro_usdc` (complete per fill); `orders.fill_fees` for per-leg detail.
- **Per-user legs**: a fill counts for both `maker_user_id` and `taker_user_id`. Use a `UNION ALL` of the two sides when computing per-user activity.
- **Bots**: `user_id LIKE 'u_bot_%'`. Every user/volume metric must allow `include_bots=false` (default) and `true`.

### 4.3 Roles

| Capability | OWNER | OPERATOR | ANALYST |
|---|:-:|:-:|:-:|
| View everything | ✓ | ✓ | ✓ |
| Export CSV | ✓ | ✓ | ✓ |
| Create / import / template contracts | ✓ | ✓ | |
| Change contract state, halt events | ✓ | ✓ | |
| Suspend users, revoke keys, edit limits | ✓ | ✓ | |
| Exchange mode, maintenance | ✓ | ✓ | |
| Propose resolution | ✓ | ✓ | |
| Approve resolution / settle | ✓ | ✓ (not own proposal) | |
| Credit funds, promo credits | ✓ | | |
| Fee schedule, feature flags | ✓ | | |
| Manage operators, settings | ✓ | | |

Enforce in the backend (`op.require(Role::Operator)?`). The UI only hides buttons; it is not the control.

### 4.4 Audit

- Every mutation calls `audit::record(...)` **in the same DB transaction** as the change when the change is SQL, or immediately after a successful gRPC call (with the request and response summary).
- `detail` holds before/after values for edits (e.g. old and new limits).
- Action names: `<area>.<verb>`, e.g. `contract.create`, `contract.transition`, `user.suspend`, `apikey.revoke`, `exchange.set_mode`, `resolution.propose`, `resolution.approve`, `settlement.run`, `funds.credit`, `template.update`, `operator.create`.

### 4.5 Security

- Admin app only reachable via VPN or IP allow-list (decision in section 18).
- Passwords: Argon2id via `sarvex_auth::hash_password` / `verify_password`.
- Lockout: 5 failed logins → 15 min lock (`admin.operators.failed_attempts`, `locked_until`).
- Session JWT: HS256, `iss=sarvex-admin`, `aud=sarvex-admin`, claims `sub` (operator_id), `role`, `exp`. On each request re-load the operator and reject if `status != ACTIVE` (so disabling an operator is immediate).
- Two-factor login (TOTP) — Phase 10, or Phase 0 if the panel is internet-facing.
- Never log tokens, passwords, API key plaintext, or full emails at info level.
- Rate limit `/admin/v1/auth/login` (per IP, 10/min).

### 4.6 Frontend

- `admin/` app: React 19, Vite, React Router, recharts. Plain CSS with variables (light + dark).
- Numbers, tickers and IDs in Geist Mono (product rule). UI text in a sans serif.
- Sentence-case labels, no all-caps eyebrows. Destructive actions use a confirm dialog that repeats exactly what will happen ("Suspend u_8f3… — their open orders stay working").
- Every screen: loading state, empty state that says what to do, error state that says what failed.
- Global search (Ctrl/Cmd+K) from Phase 0 shell.
- Auto-refresh toggles on live screens (command center, health, explorer): 10 s default.

### 4.7 Performance

- Every analytics query must run < 500 ms on 10 M fills. Add indexes in migrations (CONCURRENTLY), and add daily rollup tables (Phase 9) once fills exceed ~5 M.
- Admin-svc uses its own DB pool (`DB_MAX_CONNECTIONS=5`) and `DB_STATEMENT_TIMEOUT_MS=15000` so it can never starve trading services.
- Prefer a read replica for analytics once one exists (`ADMIN_READ_DATABASE_URL`, optional).

---

## 5. Phase overview

| Phase | Goal | Steps | Depends on | Release |
|---|---|---|---|---|
| 0 | Foundation: service, auth, audit, UI shell | 1–5 | — | internal |
| 1 | Start tracking (logins, usage, location, book snapshots) | 6–12 | 0 | silent (no UI) |
| 2 | See everything, read-only | 13–21 | 0 | **Release 1** (whole team) |
| 3 | Contracts on autopilot | 22–28 | 0, 2 | **Release 2** |
| 4 | Act on users and the exchange | 29–34 | 0, 1 (step 9), 2 | Release 3 |
| 5 | Resolution and settlement | 35–40 | 2, 3 | Release 3 |
| 6 | Money integrity and risk | 41–44 | 2 | Release 4 |
| 7 | Alerts and reports | 45–47 | 2, 6 | Release 4 |
| 8 | Surveillance and compliance | 48–54 | 1, 2 | Release 5 |
| 9 | Growth and market quality | 55–61 | 1 (weeks of data), 2 | Release 5 |
| 10 | Operator usability, environment controls | 62–66 | 0 | Release 6 |

Minimum useful release: Phases 0–3. Phase 5 should follow soon after, because settlement is currently fully manual.

Rough total effort: ~110–150 dev-days for one full-stack developer; ~2.5–3.5 months with a backend + frontend pair.

---

## Phase 0 — Foundation

### Step 1. Admin database schema — Effort: S (done, needs review)

**Goal.** Tables the admin service owns.

**Data.** Migration `services/migrations/000028_admin_panel.up.sql` (full SQL in Appendix A), already wired into `migrations/run.sh` after `000027`:

- `admin.operators` — operator accounts, roles, lockout fields.
- `admin.audit_log` — append-only (update/delete triggers raise).
- `admin.settings` — key/value JSONB; seeds `listing_scheduler_enabled=true`, `auto_close_expired=false`.
- `admin.listing_templates`, `admin.listing_runs` — automated listing.
- `admin.user_usage_daily` — per user / UTC day / auth method request counts.
- Indexes (CONCURRENTLY): `orders.fills(created_at)`, `orders.orders(created_at)`, `auth.users(created_at)`, `auth.audit_events(event_type, created_at)`, `refdata.market_requests(status, created_at)`.

**Acceptance.**
- `run.sh` applies cleanly on an empty DB and re-applies cleanly on a populated DB (verified locally).
- `UPDATE admin.audit_log ...` raises `admin.audit_log is append-only`.
- Down migration drops only admin objects and the new indexes.

### Step 2. admin-svc skeleton — Effort: M

**Goal.** A running service with health, config and gRPC clients.

**Backend.**
- `Cargo.toml` deps: `anyhow, axum, chrono, serde, serde_json, sqlx, tokio, tonic, tower-http, tracing, uuid, jsonwebtoken, prost-types` (workspace) + `calamine` (Phase 3) + path deps `sarvex-contracts, sarvex-db, sarvex-auth, sarvex-runtime`.
- `AppState { pool, jwt: Arc<AdminJwt>, refdata: RefDataClient<Channel>, ledger: LedgerClient<Channel>, oracle: OracleClient<Channel>, settlement: SettlementClient<Channel> }` — all `connect_lazy`, 5 s call timeout helper `rpc(...)` (same pattern as gw-rest).
- Routes: `/healthz`, `/readyz` (DB probe), `/metrics` (reuse `sarvex_runtime::metrics::http_metrics`), and `/admin/v1/*`.
- CORS from `ADMIN_CORS_ORIGINS`. Body limit 20 MB (workbook upload), 256 KB elsewhere.
- `jobs.rs`: `run_job(name, interval, lock_key, f)` — takes `pg_try_advisory_lock(lock_key)` per tick so only one replica runs a job.

**Deploy.** Add to `services/docker-compose.yml`:
```yaml
  admin-svc:
    build: { context: .., dockerfile: services/Dockerfile, args: { SERVICE: admin-svc } }
    environment:
      POSTGRES_URL: postgres://sarvex:sarvex@postgres:5432/sarvex
      HTTP_PORT: 8090
      ADMIN_JWT_SECRET: ${ADMIN_JWT_SECRET:?set ADMIN_JWT_SECRET}
      ADMIN_BOOTSTRAP_EMAIL: ${ADMIN_BOOTSTRAP_EMAIL:-}
      ADMIN_BOOTSTRAP_PASSWORD: ${ADMIN_BOOTSTRAP_PASSWORD:-}
      ADMIN_CORS_ORIGINS: ${ADMIN_CORS_ORIGINS:-http://localhost:5174}
      REFDATA_ADDR: http://refdata-svc:50051
      LEDGER_ADDR: http://ledger-svc:50052
      ORACLE_ADDR: http://oracle-svc:50057
      SETTLEMENT_ADDR: http://settlement-svc:50058
      DB_MAX_CONNECTIONS: 5
      RUST_LOG: info
    depends_on:
      refdata-migrate: { condition: service_completed_successfully }
    ports: ["18070:8090"]
```

**Acceptance.** `docker compose up admin-svc` → `/readyz` 200. `cargo clippy -p admin-svc -- -D warnings` clean.

### Step 3. Operator login and roles — Effort: M

**API.**
| Method | Path | Role | Body / response |
|---|---|---|---|
| POST | `/admin/v1/auth/login` | public | `{email, password}` → `{token, expires_at, operator:{operator_id,email,display_name,role}}` |
| GET | `/admin/v1/auth/me` | any | operator |
| POST | `/admin/v1/auth/password` | any | `{current_password, new_password}` (min 12 chars) |
| GET | `/admin/v1/operators` | OWNER | list |
| POST | `/admin/v1/operators` | OWNER | `{email, display_name, role, password}` |
| PATCH | `/admin/v1/operators/{id}` | OWNER | `{role?, status?, display_name?}`; cannot demote/disable the last active OWNER |
| POST | `/admin/v1/operators/{id}/reset-password` | OWNER | `{new_password}` |

**Backend.**
- `Operator` Axum extractor (`FromRequestParts<AppState>`): read `Authorization: Bearer`, verify JWT, load `admin.operators` row, reject if not ACTIVE.
- Lockout as in 4.5. Same error message for unknown email and wrong password.
- Bootstrap: at startup, if no operators and bootstrap env set → insert OWNER, log `operator.bootstrap` audit.
- Update `last_login_at` on success.

**Acceptance.** Wrong password ×5 locks for 15 min; disabled operator's existing token gets 401 on next request; ANALYST calling an OPERATOR endpoint gets 403; last OWNER cannot be disabled.

### Step 4. Audit log writer — Effort: S

**Backend.** `audit::record(executor, &op, action, target_type, target_id, detail: Value)` generic over `&PgPool` and `&mut Transaction`.

**API.** (viewer is Step 21.)

**Acceptance.** Every mutation added in later phases has an integration test asserting an audit row.

### Step 5. Admin frontend shell — Effort: L

**UI.**
- `admin/` Vite app, dev port 5174, `VITE_ADMIN_API_URL`.
- Login page; token in memory + `sessionStorage` (not `localStorage`); auto-logout on 401.
- Layout: left navigation (Command center, Analytics, Users, Contracts, Listings, Settlement, Trading, Money, Risk, System, Alerts, Audit, Settings), top status strip (exchange mode, environment name, operator, role).
- Shared components: `DataTable` (server-side sort/paginate, column chooser, CSV export button hitting `?format=csv`), `StatCard`, `TimeSeriesChart`, `BarBreakdown`, `ConfirmDialog`, `JsonView`, `Money` / `Ticks` / `Ticker` / `UserLink` formatters, `DateRangePicker` (24h / 7d / 30d / 90d / custom), `Toast`.
- Global search (Cmd/Ctrl+K) → `GET /admin/v1/search?q=` (Step 21) — wire the box now, results later.
- Role-aware rendering helper `can(role, capability)` from the matrix in 4.3.

**Acceptance.** Lint + build pass; works at 1280 px and on a tablet; keyboard focus visible; dark mode.

---

## Phase 1 — Start tracking now

Ship this phase as early as possible. Nothing here has UI; it only starts collecting history that Phases 2, 8 and 9 read.

### Step 6. Login events in gw-rest — Effort: S

**Backend (gw-rest).** In `login` (`services/gw-rest/src/main.rs`), after a successful password check in **both** the demo and jwt branches, insert `auth.audit_events (subject_id, user_id, event_type='USER_LOGIN', remote_addr, user_agent, metadata)`. After a failed password check for an existing user insert `LOGIN_FAILED`. Do the insert in a `tokio::spawn` so login latency is unchanged.
- `login` does not currently receive headers; add `headers: HeaderMap` to its extractor list to read `user-agent` and the client IP (`expansion::client_ip(&headers)`).
- Also record `API_KEY_CREATED` / `API_KEY_REVOKED` in the existing key handlers.

**Acceptance.** Logging in writes exactly one `USER_LOGIN` row; a wrong password writes `LOGIN_FAILED`; unknown emails write nothing (no user to attach to).

### Step 7. Request usage counting — Effort: M

**Backend (gw-rest).** New module `src/admin_sync.rs`:
- Global `OnceLock<Arc<AdminSync>>` holding `Mutex<HashMap<(user_id, NaiveDate, AuthMethod), Counter{count, first, last}>>`.
- `admin_sync::record(&principal)` called at the end of `authenticated_principal` (one place covers every authenticated route).
- Flush task every 5 s: drain the map and upsert:
  ```sql
  INSERT INTO admin.user_usage_daily (user_id, usage_date, auth_method, request_count, first_seen_at, last_seen_at)
  SELECT * FROM UNNEST($1::text[], $2::date[], $3::text[], $4::bigint[], $5::timestamptz[], $6::timestamptz[])
  ON CONFLICT (user_id, usage_date, auth_method) DO UPDATE SET
    request_count = admin.user_usage_daily.request_count + EXCLUDED.request_count,
    first_seen_at = LEAST(admin.user_usage_daily.first_seen_at, EXCLUDED.first_seen_at),
    last_seen_at  = GREATEST(admin.user_usage_daily.last_seen_at, EXCLUDED.last_seen_at);
  ```
- On flush failure: log a warning and merge counts back into the map (bounded to 100k keys; drop beyond that).
- Map `AuthMethod::{Jwt, ApiKey, Demo}` → `'JWT' | 'API_KEY' | 'DEMO'`.
- Same for gw-ws on connection open (count connections, `auth_method` per connection) — table `admin.ws_sessions_daily(user_id, usage_date, connections, max_concurrent, total_seconds)` in migration `000029`.

**Acceptance.** 100 authenticated requests → `request_count = 100` within 10 s; p99 latency of `POST /v1/orders` unchanged in `services/loadtest`.

### Step 8. Location capture — Effort: S

**Data.** Migration `000029_tracking.up.sql`:
- `auth.users ADD COLUMN signup_ip INET, signup_country TEXT, last_ip INET, last_country TEXT, last_login_at TIMESTAMPTZ`.
**Backend.** On register and login, store IP from `x-forwarded-for` / `cf-connecting-ip` (whatever the edge sets — confirm in deployment) and country from the edge header (`cf-ipcountry` or equivalent). Do **not** call external GeoIP APIs from the request path. If no edge header exists, fall back to a local MaxMind GeoLite2 DB file (`GEOIP_DB_PATH`, optional).

**Acceptance.** Register + login populate the columns; missing headers leave them NULL without errors.

### Step 9. Instant suspension and key revocation — Effort: M

**Backend (gw-rest, `admin_sync.rs`).** Refresh task every `ADMIN_SYNC_INTERVAL_SECS` (default 10):
- `SELECT user_id FROM auth.users WHERE status <> 'ACTIVE'` → replace an in-memory `RwLock<HashSet<String>>`.
- `SELECT key_hash FROM auth.api_keys WHERE revoked_at IS NOT NULL` → `auth.revoke_api_key(hash)` for each (idempotent).
- Also pick up keys created on other gw-rest replicas: `SELECT ... WHERE revoked_at IS NULL AND created_at > $last_refresh` → `register_api_key_with_limits`.
- In `authenticated_principal`, after verification: if blocked → `403 ACCOUNT_INACTIVE`.
- If the DB is unreachable keep the last known sets (fail static, not open-and-forget).
- gw-ws: same check on connect and every 30 s for open sockets; close with code 4003 when blocked.

**Acceptance.** Setting `status='SUSPENDED'` blocks the user's live JWT and API keys within 10 s; revoking a key in SQL stops it within 10 s; reactivating restores access.

### Step 10. Frontend page tracking — Effort: M

**Data (000029).** `admin.web_events (id BIGSERIAL, occurred_at, anon_id TEXT, user_id TEXT NULL, session_id TEXT, event TEXT, path TEXT, ticker TEXT NULL, props JSONB, country TEXT, user_agent TEXT)` with index on `(occurred_at)`, `(event, occurred_at)`, `(ticker, occurred_at)`. Partition by month if volume grows (> 5 M rows/month).

**Backend (gw-rest).** `POST /v1/telemetry` — public, accepts a batch of ≤ 50 events, rate limited per IP, validates `event` against an allow-list, stores user_id if a valid token is present. Never accept free-text PII.

**Frontend (`frontend/src`).** Small `track(event, props)` helper with a queue flushed every 5 s and on `visibilitychange` using `navigator.sendBeacon`. Events:
`page_view`, `market_view` (ticker), `search` (query length + result count, not the raw query unless policy allows), `trade_ticket_open`, `order_submit`, `order_result` (status), `signup_start`, `signup_complete`, `login`, `api_docs_view`, `deposit_click`, `market_request_submit`.
Respect a cookie/consent setting; `anon_id` is a random ID in localStorage.

**Acceptance.** Events arrive within 10 s; disabling consent sends nothing; telemetry outage never breaks the app.

### Step 11. Order book snapshots — Effort: M

**Data (000029).** `admin.book_snapshots (ticker, taken_at, best_bid_ticks, best_ask_ticks, bid_depth, ask_depth, bid_levels JSONB, ask_levels JSONB, PRIMARY KEY (ticker, taken_at))`, index on `taken_at`. Retention 90 days (job deletes older rows; keep a daily rollup `admin.book_quality_daily` forever — Phase 9).

**Backend (admin-svc job).** Every 60 s, for OPEN contracts, call me-core `GetBookSnapshot` (via `sarvex-me-client`, depth 10) and insert one row per ticker. Spread the calls over the minute (one ticker every 60/N s) so me-core sees no burst.

**Acceptance.** 76 rows per minute on the demo catalog; me-core latency unchanged.

### Step 12. Rate-limit and error counters — Effort: S

**Backend (gw-rest).** In `rate_limit.rs` when a request is refused, and in `error_response` for 4xx/5xx, increment in-memory counters keyed by `(user_id or ip, usage_date, code)`; flush like Step 7 into `admin.api_errors_daily (subject TEXT, usage_date DATE, code TEXT, count BIGINT, PRIMARY KEY (subject, usage_date, code))` (000029).

**Acceptance.** Forcing 429s increments `RATE_LIMITED` for that user.

---

## Phase 2 — See everything (read-only)

All endpoints in this phase: role ANALYST or above, `GET` only, CSV export supported on lists.

### Step 13. Command center — Effort: L

**API.** `GET /admin/v1/overview` returns one object (each block computed by one query; run them concurrently with `tokio::join!`):

| Block | Source | Fields |
|---|---|---|
| `exchange` | `orders.exchange_status_now` | `effective_mode, mode, in_maintenance, message, maintenance_starts_at/ends_at, updated_at, updated_by` |
| `users` | `auth.users`, `admin.user_usage_daily`, fills legs | `total, new_24h, new_7d, active_traders_24h, active_traders_7d, active_visitors_24h, suspended` |
| `trading` | `orders.fills` ⨝ `refdata.contracts` | `volume_24h_micro, volume_7d_micro, fills_24h, contracts_traded_24h, open_orders, open_interest_contracts` |
| `revenue` | fills fee columns, `orders.maker_incentives` | `fees_24h_micro, fees_7d_micro, fees_all_micro, incentives_paid_7d_micro` |
| `funds` | `ledger.user_balances` | `cash_micro, held_micro, total_micro` (exclude bots in a separate field) |
| `contracts` | `refdata.contracts` | count per state, per kind |
| `attention` | see below | array of `{kind, count, severity, link}` |

`attention` items:
- `OPEN_PAST_CLOSE`: `state='OPEN' AND close_at < now()`.
- `AWAITING_RESOLUTION`: contracts CLOSED/RESOLVING whose event has no FINALIZED resolution.
- `SETTLEMENT_FAILED_OR_STUCK`: `settlement.settlements.status IN ('FAILED')` or `POSTING` older than 15 min; same for `event_settlements`.
- `MISSING_CLOSE_SEQ`: CLOSED/RESOLVING with `COALESCE(close_global_seq,0)=0` older than 5 min.
- `POSTING_BACKLOG`: `fill_posting_outbox` PENDING older than 60 s, or FAILED > 0.
- `PENDING_MARKET_REQUESTS`: `status IN ('REQUESTED','UNDER_REVIEW')`.
- `MARGIN_SHADOW_VIOLATIONS` (last 24 h).
- `INTEGRITY_FAILED` (Phase 6).

`GET /admin/v1/activity?since=` — merged feed of latest fills, signups, orders (large ones), contract state changes (`refdata.contract_state_history`), admin actions. Max 100 items, newest first.

**UI.** Status strip; stat cards with 24 h / 7 d deltas; contract-state bar; attention list (each item links to a filtered screen); live feed with 10 s auto-refresh.

**Acceptance.** Loads < 1 s on demo data; every number links to the screen that explains it; numbers match hand-written SQL checks in tests.

### Step 14. System health — Effort: M

**API.** `GET /admin/v1/system/health`
- Service probes: HTTP `/readyz` of every service (hostnames from compose; list in config) with latency; me-core via `GetBookSnapshot` on one ticker; NATS monitor `:8222/varz` if reachable.
- Backlogs, each `{pending, failed, oldest_pending_age_s}`: `orders.fill_posting_outbox`, `orders.execution_event_outbox`, `ledger.ledger_event_outbox`, `risk.margin_journal`, `settlement.settlement_payouts` (PENDING), `settlement.event_settlement_lines`.
- `position.consumer_offsets` lag: `max(orders.fills.global_seq) - last_global_seq` per consumer.
- Contracts missing close sequence.
- `gateway.idempotency_records` row count and count past `expires_at` (pruning health, see `ops/sarvex-prune-idempotency`).
- `orders.cancel_after` armed count, oldest `fire_at` in the past (should be ~0).
- Trigger orders stuck in `FIRING` past lease.

**UI.** Service grid (green/amber/red), backlog table with ages, lag chart (last hour, sampled by the snapshot job from Step 11 or a small `admin.health_samples` table written every minute).

**Acceptance.** Stopping `ledger-svc` turns it red within one refresh and the ledger outbox backlog grows visibly.

### Step 15. Contract catalog and detail — Effort: L

**API.**
- `GET /admin/v1/contracts?state=&kind=&category=&series=&event=&q=&closing_within_hours=&sort=` → per contract: core fields, `category/subcategory/region/pair_id/priority` from `settlement_rule`, `volume_24h_micro, volume_total_micro, fills_total, traders_total, open_interest, last_price_ticks, last_trade_at, open_orders, best_bid, best_ask` (book from latest `admin.book_snapshots`).
- `GET /admin/v1/contracts/{ticker}` → full row incl. `settlement_rule`, `payoff_rule`; event (margin model, halted, outcome grid); paired leg (same `pair_id`); state history; resolution (`oracle.resolutions` + `attestations`); settlement (`settlement.settlements`).
- `GET /admin/v1/contracts/{ticker}/book` → live me-core snapshot (depth 20).
- `GET /admin/v1/contracts/{ticker}/trades?limit=` → fills with maker/taker user IDs.
- `GET /admin/v1/contracts/{ticker}/holders?limit=` → `position.positions` sorted by `abs(net_qty)` with user link, avg cost, PnL.
- `GET /admin/v1/contracts/{ticker}/candles?interval=1h&from=&to=` → OHLCV from fills.
- `GET /admin/v1/events`, `/admin/v1/events/{event_ticker}`, `/admin/v1/series`.

**UI.** Catalog table with saved filter chips ("Open past close", "Closing in 24 h", "No trades in 7 d"). Detail page tabs: Overview (terms in plain language + raw JSON), Book, Trades, Holders, Chart, History, Resolution.

**Acceptance.** Catalog matches `SELECT count(*) FROM refdata.contracts` per filter; detail shows the binary/futures pair link for every workbook pair.

### Step 16. User directory and profile — Effort: L

**API.**
- `GET /admin/v1/users?q=&status=&type=registered|bots|all&has_balance=&country=&sort=created_at|last_active|volume_30d|cash&dir=`
  - Base set: `auth.users` (registered); `type=all` adds user IDs that only exist in `ledger.accounts` (bots, demo IDs).
  - Columns: `user_id, display_name, email, status, created_at, country, cash_micro, held_micro, volume_30d_micro, fills_30d, open_orders, positions_open, api_keys_active, last_active_at` (max of usage last_seen, last fill, last order).
- `GET /admin/v1/users/{user_id}` — profile + balances + limits (`risk.user_limits`, `risk.contract_position_limits`) + totals (lifetime volume, fees paid, realized PnL, settlement payouts).
- Tabs (each paginated): `/positions` (incl. unrealized PnL from latest price), `/orders?status=`, `/fills`, `/ledger` (entries for the user's accounts with running balance), `/settlements`, `/rfqs`, `/triggers`, `/api-keys` (prefix, scopes, limits, created, last used, revoked; **never the hash**), `/usage?days=` (usage daily by method), `/timeline` (merged: audit events, logins, orders, fills, ledger tx, admin actions on this user).

**UI.** Directory table; profile header (status badge, balances, quick stats); tabs above; right rail for notes (Step 29) and actions (Phase 4, disabled until then).

**Acceptance.** Balances equal `ledger.user_balances`; volume equals a hand query over both fill legs.

### Step 17. Order and trade explorer — Effort: M

**API.**
- `GET /admin/v1/orders?user_id=&ticker=&status=&side=&min_count=&from=&to=&reject_code=` (keyset pagination on `created_at, order_id`).
- `GET /admin/v1/orders/{order_id}` → order + its fills + fill postings + fee rows + hold (`ledger.holds`).
- `GET /admin/v1/fills?user_id=&ticker=&from=&to=&min_notional=`.
- `GET /admin/v1/rfqs`, `/admin/v1/trigger-orders`.

**UI.** Two tables with a shared filter bar; row → side panel with the full lifecycle.

**Acceptance.** Explorer pages through 1 M orders without offset scans (keyset only).

### Step 18. Settlement records (read-only) — Effort: S

**API.** `GET /admin/v1/settlements` (ISOLATED, from `settlement.settlements`), `GET /admin/v1/settlements/{ticker}` (+ `settlement_payouts`), `GET /admin/v1/event-settlements`, `/{event_ticker}` (+ lines, positions snapshot), `GET /admin/v1/resolutions` (`oracle.resolutions` + attestations).

**Acceptance.** Every SETTLED contract appears with total payout and positions settled.

### Step 19. Ledger browser — Effort: M

**API.** `GET /admin/v1/ledger/accounts?q=&type=`, `/ledger/accounts/{account_id}/entries`, `/ledger/transactions?reason_code=&from=&to=`, `/ledger/transactions/{tx_id}` (all entries, metadata), `/ledger/holds?status=&user_id=`.
House accounts to pin at the top: `REVENUE:TRADING_FEES`, `REVENUE:SETTLEMENT_ROUNDING`, `EXPENSE:MAKER_INCENTIVES`, `LIAB:HOUSE:CLEARING:*`, escrow accounts.

**Acceptance.** Every transaction view shows DR total = CR total.

### Step 20. Analytics, first pass — Effort: L

**API.**
- `GET /admin/v1/analytics/daily?days=30&include_bots=false` → array per UTC day: `signups, active_traders, active_visitors (usage), logins, orders, fills, contracts_traded, volume_micro, fees_micro, new_funded_users`.
  Build with `generate_series(current_date - $days + 1, current_date, '1 day')` LEFT JOIN each daily aggregate.
- `GET /admin/v1/analytics/breakdown?dim=category|kind|series|region&days=` → `volume, fills, traders, open_interest` per bucket.
- `GET /admin/v1/analytics/top-markets?days=&by=volume|fills|traders|open_interest&limit=`.
- `GET /admin/v1/analytics/top-users?days=&by=volume|fills|fees|pnl&limit=&include_bots=`.
- `GET /admin/v1/analytics/heatmap?days=` → 7×24 grid of fills (UTC; UI offers IST/GST/SGT display shift).
- `GET /admin/v1/analytics/bot-share?days=` → daily volume split human/bot.
- `GET /admin/v1/analytics/orders?days=` → fill rate, cancel rate, reject rate by `reject_code`, average size, limit vs IOC (`tif`).

**UI.** Analytics page with a date-range picker and bot toggle; charts: volume/fees (bars), active traders/signups (lines), category breakdown (horizontal bars), heatmap, top tables.

**Acceptance.** Daily totals sum to the 30-day total; bot toggle changes numbers; every chart has a CSV download.

### Step 21. Audit log viewer and global search — Effort: S

**API.**
- `GET /admin/v1/audit?operator=&action=&target_type=&target_id=&from=&to=`.
- `GET /admin/v1/search?q=` → up to 5 hits each: users (id/email/name), contracts (ticker/question), events, orders (exact id), fills (exact id), API keys (prefix).

**Acceptance.** Searching an order ID jumps straight to it; audit shows before/after for every edit.

**Release 1 checklist:** Steps 1–21 done, Phase 1 collecting, deployed behind the access policy from section 18.

---

## Phase 3 — Contracts on autopilot

### Step 22. Shared contract builder — Effort: L

**Goal.** One function that validates and lists contracts. Manual create, workbook import, templates and market requests all call it, so rules live in one place.

**Backend (`builder.rs`).**

```rust
pub struct SeriesDraft { series_ticker: String, title: String, description: Option<String> }
pub struct EventDraft {
    event_ticker: String, series_ticker: String, title: String, description: Option<String>,
    expected_resolution_at: DateTime<Utc>,
    outcome_divider: Option<i64>, outcome_step: Option<i64>,   // optional grid for cross-margin readiness
}
pub struct ContractDraft {
    ticker: String, event_ticker: String, series_ticker: String,
    kind: Kind,                          // BINARY | SCALAR
    question: Option<String>,            // required for BINARY
    underlying: Option<String>,          // required for SCALAR
    tick_size: i64, min_price_ticks: i64, max_price_ticks: i64,
    divider: i64,                        // display ticks per unit (binary: 100)
    multiplier_micro_per_display_unit: Option<i64>,   // SCALAR only
    max_order_size: i64, position_limit_per_user: i64,
    state: InitialState,                 // DRAFT | LISTED | OPEN
    open_at: Option<DateTime<Utc>>, close_at: DateTime<Utc>, expected_resolution_at: DateTime<Utc>,
    settlement_source: String,
    payoff: Option<PayoffDraft>,         // BINARY only, see below
    payout_ticks: i64,                   // default 100
    meta: ContractMeta,                  // goes into settlement_rule
}
pub struct ContractMeta {
    category: String, subcategory: String, region: String, pair_id: String,
    priority: String, short_title: String, why_now: String,
    encoding: Encoding { divider, decimals, prefix, suffix, compact_thousands },
    source: ListingSource,               // MANUAL | IMPORT | TEMPLATE(id) | REQUEST(id)
    extra: serde_json::Value,            // workbook columns etc.
}
pub enum PayoffDraft {
    Above { strike: Decimal, inclusive: bool },      // ">" / ">="
    Below { strike: Decimal, inclusive: bool },      // "<" / "<="
    Between { lo: Decimal, hi: Decimal },            // inclusive both ends
    Categories { yes_values: Vec<String> },
}
pub struct BuildResult { created: Vec<String>, skipped: Vec<(String, String /*reason*/)>, errors: Vec<(String, String)> }

pub async fn list_contracts(pool, op, source, series: Vec<SeriesDraft>, events: Vec<EventDraft>,
                            contracts: Vec<ContractDraft>, dry_run: bool) -> BuildResult
```

**Validation (reject with a precise message per contract):**
- Ticker: `^[A-Z0-9][A-Z0-9.\-]{2,63}$`; binaries start `SX-`, futures `SXF-` (warning, not error, so other prefixes stay possible).
- Unresolved template text anywhere (`<K>`, `{`, `}`, `<candidate>`) → error (rule from `agent.md`).
- `tick_size > 0`; `min_price_ticks > 0`; `min < max`; `min % tick == 0`; `max % tick == 0`.
- BINARY: `tick_size=1`, `min=1`, `max=99`, `payout_ticks=100`, `divider=100`, `question` non-empty, `multiplier_micro_usdc = NULL`, `tick_value_micro = 0`, `multiplier_micro_per_display_unit = NULL` (exactly like the seeded binaries).
- SCALAR: `underlying` non-empty, `divider > 0`, `multiplier_micro_per_display_unit > 0`, `tick_value_micro = multiplier / divider > 0` and `multiplier % divider == 0` (no silent rounding), `payoff = None`.
- Times: `close_at > now()` for OPEN/LISTED (allow past only for DRAFT); `expected_resolution_at >= close_at`; `open_at <= close_at`.
- Ticker date code (if present, see Step 25 parser) must equal the `close_at` date in UTC or the previous day — warning otherwise.
- Pair rule: if two drafts share `pair_id` and one is SCALAR, both must have the same `close_at` and `settlement_source` agency (co-expiry; warning if source text differs).
- `category` must be one of the frontend sections (`Economics, Finance, Crypto, Commodities, Climate, Geopolitics / Shipping, Elections, Energy`) — warning for others because the public site files them under "Other".
- `settlement_source` non-empty.
- Existing ticker → `skipped: "already exists"` (never overwrite a live contract).
- Existing event → reused only if `series_ticker` matches; its `margin_model` is never changed here.

**Payoff rule** (binary, matches the existing backfill convention, `d` = outcome divider):
| Draft | `payoff_rule` |
|---|---|
| `> s` | `{"type":"range","lo": s*d + 1, "hi": null, "outcome_divider": d}` |
| `>= s` | `{"type":"range","lo": s*d, "hi": null, "outcome_divider": d}` |
| `< s` | `{"type":"range","lo": null, "hi": s*d - 1, "outcome_divider": d}` |
| `<= s` | `{"type":"range","lo": null, "hi": s*d, "outcome_divider": d}` |
| between `a..b` | `{"type":"range","lo": a*d, "hi": b*d, "outcome_divider": d}` |
| categories | `{"type":"categories","yes_values":[...]}` |
`s*d` must be an integer (use a decimal type, e.g. `rust_decimal`, never `f64`), else error "strike has more decimals than the outcome divider allows".

**`settlement_rule`** written as (same keys the public frontend reads):
```json
{ "type": "binary_event | scalar_numeric",
  "category": "...", "subcategory": "...", "region": "...", "pair_id": "...", "priority": "...",
  "leg": "Binary | Futures", "short_title": "...", "why_now": "...",
  "encoding": {"divider": 100, "decimals": 2, "suffix": "¢"},
  "listing": {"source": "TEMPLATE", "template_id": 7, "operator": "ops@sarvaex.com", "listed_at": "..."},
  "workbook": { ...original workbook columns when imported... } }
```

**Insert (one transaction per batch, `dry_run` rolls back):**
1. `INSERT INTO refdata.series ... ON CONFLICT (series_ticker) DO NOTHING`.
2. `INSERT INTO refdata.events ... ON CONFLICT (event_ticker) DO NOTHING`.
3. `INSERT INTO refdata.contracts (... , listed_at = now() if state<>'DRAFT', open_at, ...) ON CONFLICT (ticker) DO NOTHING RETURNING ticker`.
4. `INSERT INTO refdata.contract_state_history (ticker, old_state NULL, new_state, reason, changed_by 'admin:<email>')`.
5. `INSERT INTO admin.listing_runs (...)` with created/skipped/errors.
6. `audit.record('contract.create', ...)` per batch with ticker list.

The insert into `refdata.contracts` fires `trg_contracts_lifecycle` → gw-ws announces the new market. Order-router creates the book on first order. No other service needs to be told.

**Do not** touch seed tickers or series `XLSX-STANDARD` / `XLSX-REGIONAL` — seeds rewrite them on every start. Admin-created contracts use their own series (e.g. `SX-AUTO-*`, or the series the operator picks), so seed reruns never overwrite them. **Document this in `agent.md`.**

**Acceptance.** Unit tests for every validation rule and payoff conversion; integration test: build a binary+future pair → both appear in `GET /v1/markets` on gw-rest, an order on the binary is accepted, and the public frontend shows it in the right category.

### Step 23. Pre-listing quality checks — Effort: M

Part of the builder output; shown in every listing UI before commit.

Checks (each `{code, severity: error|warning, message}`):
`MISSING_SOURCE`, `UNRESOLVED_TEMPLATE_TEXT`, `TICKER_DATE_MISMATCH`, `PAIR_NOT_COEXPIRING`, `PAIR_SOURCE_TEXT_DIFFERS`, `STRICTNESS_UNSTATED` (question has "above/below" but no "or equal"/"strictly" and payoff inclusive flag differs from wording), `SCALAR_SCALING_INVALID`, `BAND_DOES_NOT_CONTAIN_STRIKES` (binary strikes of the same pair outside the future's price band), `UNKNOWN_CATEGORY`, `CLOSE_IN_PAST`, `RESOLUTION_BEFORE_CLOSE`, `DUPLICATE_QUESTION` (same question text already OPEN), `LICENCE_MISSING` (Phase 8, step 53), `REGION_RESTRICTED` (Phase 8, step 52).

Errors block commit. Warnings require a tick box "list anyway" and are recorded in the audit detail.

### Step 24. Manual create form — Effort: M

**API.**
- `POST /admin/v1/contracts/validate` — body `{series?, event?, contracts:[ContractDraft]}` → builder `dry_run` result + checks.
- `POST /admin/v1/contracts` — same body, commits. Role OPERATOR.

**UI.** Wizard:
1. Type: binary / future / binary + future pair / binary strike ladder (many strikes, one event).
2. Event: pick existing or create (ticker, title, expected resolution).
3. Terms: question / underlying, strike(s) + comparator, close time (with timezone picker; stored UTC), resolution time, source, category, region, priority, short title.
4. Futures numbers: tick size, price band (min/max in display units → converted to ticks), divider, multiplier "US$ per 1 unit" (→ micro). Show a live example: "A move of 1.00 = US$100 per contract".
5. Limits: max order size, position limit (defaults 100,000 / 250,000 like the catalog).
6. Review: rendered market card (same look as the public card), JSON, quality checks → "List N contracts".

Initial state: OPEN (default), LISTED (visible, not tradable) or DRAFT (hidden).

**Acceptance.** A strike ladder of 10 strikes + 1 future lists in one click and appears in the public Discover page under the chosen category.

### Step 25. Workbook import — Effort: L

**API.**
- `POST /admin/v1/import/workbook` (multipart, ≤ 20 MB) → `{import_id, sheets:[...], rows:[ImportRow]}`; parsed rows are kept in `admin.import_sessions (import_id UUID, operator, file_name, file_sha256, rows JSONB, created_at)` for 24 h (migration 000030).
- `PATCH /admin/v1/import/{import_id}/rows/{row_key}` — operator fills missing numbers (futures band, multiplier, divider, strike for ATM rows, close time override).
- `POST /admin/v1/import/{import_id}/commit` — `{row_keys:[...], initial_state}` → builder.

**Parsing (`import.rs`, crate `calamine`).**
- Sheets `1_Standard_Contracts` and `2_Regional_Retail_Contracts`; header row = the row whose first cell is `Pair ID` (row 4 today; find it, don't hard-code). Map columns by header text, not position. Mapping in Appendix E.
- Skip rows whose category starts with `Sports` (platform rule).
- Series: `XLSX-IMPORT-STANDARD` / `XLSX-IMPORT-REGIONAL` (not the seed series — see Step 22).
- Event ticker: `XEV-<Pair ID>` (same convention as the seed). If that event already exists with different dates, suffix the date code: `XEV-<Pair ID>-<DATE>`.
- **Ticker date parser**: find `(\d{2})(JAN|FEB|MAR|APR|MAY|JUN|JUL|AUG|SEP|OCT|NOV|DEC)(\d{2})?` in the ticker. `26OCT30` → 2026-10-30; `26OCT` → last day of Oct 2026; `27JAN01` → 2027-01-01. Optional hour `H17` / `H0800Z`. `close_at` = that date 23:59 UTC unless the hour is given (convert ET/JST/etc. only if the "Expiry / Last trading time" column states a zone — otherwise flag `CLOSE_TIME_ASSUMED`).
- Binaries: fully determined (tick 1, 1–99, payout 100, divider 100). Strike from the ticker suffix `T<num>` (above, strict by default; `B<num>` = bracket → needs width, flagged), payoff left NULL unless the operator confirms comparator.
- Futures: `NEEDS_INPUT` for tick size, band, divider and multiplier. Pre-fill suggestions: copy from the existing seeded future with the same root (`SXF-WTI-*` → tick 50, band 5000–15000, divider 100, multiplier 10,000,000) when one exists.
- Template placeholders (`K`, `<candidate>`, `ATM` without strike) → `NEEDS_INPUT`.
- Row status: `NEW`, `EXISTS` (ticker already in DB — shown, not importable), `NEEDS_INPUT`, `INVALID`, `SKIPPED_SPORTS`.

**UI.** Upload → summary counts by status → table grouped by Pair ID (binary + future side by side) → inline edit for `NEEDS_INPUT` → quality checks → select → "List selected".

**Acceptance.** Importing the current `Contracts.xlsx` shows all 76 existing tickers as `EXISTS`; adding a new row to the workbook and re-uploading shows exactly that row as `NEW`; re-committing the same file is a no-op.

### Step 26. Rolling templates and scheduler — Effort: XL

**Goal.** Series that roll (daily BTC ladder, monthly CPI, every FOMC/ECB/RBI meeting) list themselves ahead of time.

**Template spec** (stored in `admin.listing_templates.spec`, full example in Appendix D):
- `series`: ticker + title.
- `meta`: category, subcategory, region, priority.
- `schedule`: one of
  - `{"every":"HOURLY","minute":0}`
  - `{"every":"DAILY","close_time":"21:00","timezone":"America/New_York","weekdays":[1,2,3,4,5]}`
  - `{"every":"WEEKLY","weekday":5,"close_time":"..."}`
  - `{"every":"MONTHLY","day":-1 /* last day */, "close_time":"..."}`
  - `{"every":"DATES","dates":["2026-12-09T19:00:00Z","2027-01-27T19:00:00Z"]}` (meeting calendars)
- `lead`: number of future periods to keep listed (e.g. 3 days, 2 months).
- `open_before`: duration before close at which to list (alternative to `lead`).
- `event`: `ticker` pattern + `title` pattern.
- `binary` (optional): `ticker`, `question` patterns, `comparator`, `strikes` (list of strings, kept verbatim for the ticker: `"4.00"`, `"80000"`), `outcome_divider`, limits.
- `future` (optional): `ticker`, `underlying` patterns, tick size, band, divider, multiplier, encoding.
- `settlement_source`, `resolution_delay_minutes` (expected resolution = close + delay).
- `initial_state`.

**Placeholders.** `{DATE}` → `26OCT30`, `{YYYYMMDD}`, `{DATE_LONG}` → `Fri 30 Oct 2026`, `{MONTH}` → `26OCT`, `{MONTH_LONG}` → `October 2026`, `{HOUR}` → `17`, `{TIME_LOCAL}` → `17:00 ET`, `{STRIKE}` → strike text, `{STRIKE_FMT}` → `80,000`. Unknown placeholder = validation error at save time.

**Expansion.** `expand(spec, from, to) -> Vec<(SeriesDraft, EventDraft, Vec<ContractDraft>)>` — pure function, unit-tested with fixed clocks, DST changes, month ends, leap day.

**Scheduler job** (every 60 s, advisory lock `0xAD01`, skipped if setting `listing_scheduler_enabled=false`):
1. For each enabled template: compute the next `lead` periods (or periods whose list time ≤ now).
2. Build drafts → builder (`source=SCHEDULER`, operator = template creator) → existing tickers are skipped, so reruns are idempotent.
3. Update `last_run_at`, `last_error`; write `listing_runs` only when something was created or failed (avoid one row per minute).
4. A template that errors 3 runs in a row is auto-disabled and raises an alert (Phase 7).

**API.**
- `GET/POST /admin/v1/templates`, `GET/PUT/DELETE /admin/v1/templates/{id}` (delete = disable + keep history).
- `POST /admin/v1/templates/validate` → spec errors.
- `POST /admin/v1/templates/{id}/preview?days=30` → the exact contracts it would list (with quality checks).
- `POST /admin/v1/templates/{id}/run` → list now (manual).
- `GET /admin/v1/listing-runs?template_id=&source=`.

**UI.** Template list (enabled, next listing time, last run, last error); editor with form + JSON tab; preview calendar; run history.

**Starter templates to ship (disabled by default):** BTC daily ladder (from `SX-BTCD`/`SXF-BTCD`), ETH daily, BTC 15-minute up/down, US CPI YoY monthly, FOMC decision by meeting dates, ECB, RBI, AAA gas weekly, WTI daily settle.

**Acceptance.** With a fake clock, a DAILY template with `lead=3` keeps exactly three future events listed across a week; restarting admin-svc never duplicates; DST transition keeps 17:00 ET correct.

### Step 27. Market request handling — Effort: M

**Data.** `refdata.market_requests` exists. Migration 000030 adds `reviewed_by TEXT, reviewed_at TIMESTAMPTZ, internal_note TEXT`.

**API.**
- `GET /admin/v1/market-requests?status=&category=`.
- `PATCH /admin/v1/market-requests/{id}` `{status: UNDER_REVIEW|DECLINED, decline_reason?, internal_note?}` (decline requires reason — users see it in their request list).
- `POST /admin/v1/market-requests/{id}/list` → body = builder payload; on success sets `status='LISTED'`, `listed_ticker`.

**UI.** Queue with counts per status; "Start listing" opens the Step 24 wizard pre-filled (question, kind, category, source).

**Acceptance.** User sees LISTED + ticker in their existing "My requests" view on the public site.

### Step 28. Lifecycle controls — Effort: M

**API (role OPERATOR, all audited):**
- `POST /admin/v1/contracts/{ticker}/transition` `{new_state, reason}` → refdata gRPC `TransitionState`. Allowed transitions enforced in admin-svc:
  `DRAFT→LISTED|OPEN|CANCELLED`, `LISTED→OPEN|CANCELLED`, `OPEN→HALTED|CLOSED`, `HALTED→OPEN|CLOSED`, `CLOSED→RESOLVING`. (`SETTLED` only via settlement-svc. `CANCELLED` of a contract with positions → blocked; needs a refund flow, see section 18.)
- `POST /admin/v1/contracts/bulk-transition` `{tickers[], new_state, reason}` (e.g. close an entire event).
- `POST /admin/v1/events/{event_ticker}/halt` `{halted: bool, reason}` → `UPDATE refdata.events SET trading_halted` (order-router rejects new orders with `EVENT_HALTED`; cancels and settlement continue).
- `PUT /admin/v1/settings/{key}` (OWNER) for `auto_close_expired`, `auto_open_scheduled`.

**Jobs:**
- **Auto-close** (if `auto_close_expired=true`, every 60 s): `OPEN|HALTED` contracts with `close_at <= now()` → `TransitionState(CLOSED, "auto-close at close_at")`; one `listing_runs` row with `source='AUTO_CLOSE'`. Before enabling in an environment, list what it would close (`GET /admin/v1/jobs/auto-close/preview`).
- **Auto-open** (if enabled): `LISTED` contracts with `open_at <= now()` → `OPEN`.

**UI.** State buttons on contract detail and bulk actions on the catalog, each with a confirm dialog showing open orders and open interest that will be affected.

**Acceptance.** Closing via the panel records `close_global_seq` (refdata reconciler) within 30 s; halting an event makes a new order return `EVENT_HALTED`.

**Release 2 checklist:** contracts can be listed by form, workbook, template and request; auto-close preview reviewed before turning it on in production.

---

## Phase 4 — Act on users and the exchange

All endpoints role OPERATOR unless noted; all audited with before/after.

### Step 29. User actions — Effort: M

**Data (000030).** `admin.user_notes (note_id BIGSERIAL, user_id TEXT, operator_email TEXT, body TEXT, pinned BOOL, created_at)`.

**API.**
- `POST /admin/v1/users/{user_id}/status` `{status: ACTIVE|SUSPENDED|CLOSED, reason, cancel_open_orders: bool}` → `UPDATE auth.users SET status, updated_at`; insert `auth.audit_events ('ADMIN_STATUS_CHANGE')`. gw-rest blocks within 10 s (Step 9).
- `POST /admin/v1/users/{user_id}/cancel-orders` `{ticker?}` → for each OPEN/PARTIAL order call order-router `CancelOrder` (gRPC) as the system (metadata `x-sarvex-system`, see `exchange_ctl.rs`); report per-order result.
- `POST /admin/v1/api-keys/{key_id}/revoke` `{reason}` → `UPDATE auth.api_keys SET revoked_at=now()`; gw-rest drops it within 10 s.
- `GET/POST/DELETE /admin/v1/users/{user_id}/notes`.

**UI.** Action panel on the profile; suspension shows a red banner on the profile with reason and operator.

**Acceptance.** Suspended user's open orders are cancelled when requested; their API key gets 403 within 10 s; notes appear on the timeline.

### Step 30. Risk limits — Effort: S

**API.**
- `PUT /admin/v1/users/{user_id}/limits` `{kyc_tier, max_order_size_micro_usdc, daily_loss_limit_micro_usdc}` → prefer risk-svc gRPC `UpdateUserLimits` (exists in `risk.proto`); fallback upsert `risk.user_limits`.
- `PUT /admin/v1/users/{user_id}/position-limits/{ticker}` `{max_qty}` / `DELETE` → `risk.contract_position_limits`.

**Acceptance.** An order above the new max is rejected by risk-svc.

### Step 31. Exchange controls — Effort: S

**API.**
- `GET /admin/v1/exchange` → `orders.exchange_status_now`.
- `PUT /admin/v1/exchange/mode` `{mode: OPEN|CANCEL_ONLY|CLOSED, message}` → `UPDATE orders.exchange_status SET mode, message, updated_at=now(), updated_by='admin:<email>' WHERE id`.
- `PUT /admin/v1/exchange/maintenance` `{starts_at, ends_at, during: CANCEL_ONLY|CLOSED, message}`; `DELETE` clears.
(Same effect as the `order-router exchange-mode` CLI; router reloads within 1 s and publishes `NOTIFY exchange_status`.)

**UI.** Prominent control on the command center with a typed confirmation ("type CLOSED to confirm") for CLOSED.

**Acceptance.** Setting CANCEL_ONLY makes new orders fail and cancels succeed within 2 s; the status strip updates.

### Step 32. Fund credits — Effort: S (OWNER only)

**API.** `POST /admin/v1/users/{user_id}/credit` `{amount_micro_usdc, note}` + `Idempotency-Key` → ledger gRPC `AdminCreditDeposit`. Cap per call (`ADMIN_MAX_CREDIT_MICRO`, default 100,000 USDC); above the cap requires a second OWNER approval (reuse the approval table from Step 37).

**Acceptance.** Balance updates in `ledger.user_balances`; retry with the same key does not double-credit.

### Step 33. API key management — Effort: S

**API.**
- `GET /admin/v1/api-keys?user_id=&active=&scope=` (prefix, owner, scopes, limits, created, last used, revoked) + usage join (`orders.key_daily_usage`, `admin.api_errors_daily`).
- `PATCH /admin/v1/api-keys/{key_id}/limits` `{limits}` → same JSON shape as `sarvex_domain::guards::KeyLimits`; validate with that crate (add it as a dependency) so the gateway can always read it.
- Revoke: Step 29.

**Acceptance.** Tightened limits apply after the gw-rest refresh (extend Step 9 refresh to reload limits for changed keys — track `updated_at` on `auth.api_keys`, add column in 000030).

### Step 34. Announcements — Effort: M

**Data (000030).** `admin.announcements (id, title, body, severity info|warning|critical, audience all|logged_in|country list, starts_at, ends_at, created_by, created_at)`.
**API.** Admin CRUD under `/admin/v1/announcements`; public `GET /v1/announcements/active` in gw-rest (cached 30 s).
**Frontend (public).** Banner component under the navbar; dismissible per announcement (stored locally).

**Acceptance.** Scheduled maintenance announcement shows exactly in its window.

---

## Phase 5 — Resolution and settlement

Flow this phase implements, per contract:

```
OPEN ──close (auto or manual)──▶ CLOSED ──(close_global_seq recorded)──▶
  propose outcome (+ evidence) ──▶ second operator approves ──▶ oracle AdminForceResolution (FINALIZED)
  ──▶ 30-min review window (public notice) ──▶ settle (SettleContract / SettleEvent) ──▶ SETTLED
```

### Step 35. Resolution calendar and queue — Effort: M

**Data (000031).** `admin.source_calendar (id, source TEXT, label TEXT, release_at TIMESTAMPTZ, event_tickers TEXT[], url TEXT)` — maintained by hand or imported from CSV (BLS, Fed, ECB, RBI, BOJ, Eurostat release calendars).

**API.**
- `GET /admin/v1/resolution/queue` → contracts `CLOSED|RESOLVING` (and `OPEN` past close) grouped by event, with: close sequence recorded?, resolution status, proposal status, expected resolution time, positions count, open interest, total at stake.
- `GET /admin/v1/resolution/calendar?from=&to=` → upcoming releases joined to contracts.

**UI.** Queue table with step indicators (Closed → Proposed → Approved → Review window → Settled).

### Step 36. Settlement preview — Effort: L

**API.** `POST /admin/v1/events/{event_ticker}/settlement-preview` `{numeric_value? (display units), categorical_value?}` → per contract: YES/NO winner (binary, via `payoff_rule`) or final value (future), per-user payout list (from `position.positions`, or `risk.margin_positions` for PORTFOLIO events), totals, escrow available vs needed, rounding.
- Implement the same payout maths as settlement-svc. **Move the pure payout functions from `settlement-svc/src/main.rs` (`compute_payout`, `binary_unit_payout_micro`, `winner_payout`) into `sarvex-domain`** and call them from both services, so preview and real settlement can never disagree. Add a test that compares preview to an actual settlement on test data.
- Binaries without a `payoff_rule` → preview requires the operator to choose YES/NO explicitly and flags it.

**UI.** Value input with unit hint (e.g. "%", "$/bbl"); results table; download CSV.

### Step 37. Two-person resolution approval — Effort: L

**Data (000031).**
```sql
admin.approvals (
  approval_id BIGSERIAL PRIMARY KEY,
  kind TEXT CHECK (kind IN ('RESOLUTION','LARGE_CREDIT','FEE_CHANGE','EXCHANGE_CLOSE')),
  target TEXT NOT NULL,                 -- event_ticker, user_id, ...
  payload JSONB NOT NULL,               -- value, justification, evidence
  status TEXT CHECK (status IN ('PENDING','APPROVED','REJECTED','EXECUTED','EXPIRED')),
  proposed_by UUID, proposed_at, decided_by UUID, decided_at, decision_note TEXT,
  executed_at, execution_result JSONB,
  UNIQUE (kind, target) WHERE status IN ('PENDING','APPROVED')   -- partial unique index
)
admin.evidence (evidence_id, approval_id, kind url|file|value, url, file_name, sha256, content BYTEA NULL, note, added_by, added_at)
```

**API.**
- `POST /admin/v1/events/{event_ticker}/resolution/propose` `{numeric_value?|categorical_value?, source, justification, evidence:[...]}`.
- `POST /admin/v1/approvals/{id}/approve|reject` `{note}` — approver ≠ proposer (backend check).
- On approve: call oracle `AdminForceResolution {event_ticker, value, admin_user_id: "admin:<approver>", justification}` → mark `EXECUTED`; record `review_window_ends_at = now() + ADMIN_REVIEW_WINDOW_MINUTES (30)`.
- `GET /admin/v1/approvals?status=&kind=`.

**Acceptance.** Same operator cannot approve own proposal; oracle resolution becomes FINALIZED with the approved value; audit has both people.

### Step 38. Settle contracts and events — Effort: M

**API.**
- `POST /admin/v1/events/{event_ticker}/settle` → if event `margin_model='PORTFOLIO'` call `SettleEvent`, else `SettleContract` for every contract of the event (sequentially, continue on error, report per ticker). Refuse while the review window is open (unless OWNER override with reason).
- `POST /admin/v1/contracts/{ticker}/settle` (single).
- Retry = call again (settlement-svc is idempotent; COMPLETED returns the existing result).

**Job.** Optional `auto_settle_after_review` setting: when the window ends and nothing is disputed, settle automatically.

**UI.** Progress per contract (payouts posted / total) polling `settlement.settlement_payouts` status.

**Acceptance.** Settling the demo event pays winners, contract → SETTLED, ledger integrity checks (Phase 6) still pass.

### Step 39. Public settlement notices — Effort: M

**Data (000031).** `refdata.settlement_notices (event_ticker PK, value_display TEXT, source TEXT, source_url TEXT, published_at, review_window_ends_at, status PUBLISHED|DISPUTED|FINAL)`.
**API.** Admin writes it on approval (Step 37). Public `GET /v1/events/{event_ticker}/notice` in gw-rest.
**Frontend (public).** Contract page shows "Outcome: 3.4% (BLS, published 08:30 ET). Payout after 09:00 ET."

### Step 40. Dispute queue — Effort: M

**Data (000031).** `refdata.disputes (dispute_id, event_ticker, user_id, reason TEXT ≤ 1000, evidence_url, status OPEN|UPHELD|REJECTED, decided_by, decision_note, created_at, decided_at)`.
**API.** Public `POST /v1/events/{event_ticker}/disputes` (only users with a position, only during the review window, 1 per user per event). Admin `GET /admin/v1/disputes`, `POST /admin/v1/disputes/{id}/decide`. An OPEN dispute blocks auto-settle; UPHELD requires a new proposal (Step 37) before settlement.

**Release 3 checklist:** Phases 4 and 5 done; settlement runbook written in `services/SECURITY_AND_OPERATIONS.md`.

---

## Phase 6 — Money integrity and risk

### Step 41. Automated integrity checks — Effort: L

**Data (000032).** `admin.integrity_runs (run_id, started_at, finished_at, status PASS|FAIL|ERROR)`, `admin.integrity_results (run_id, check_code, status, observed JSONB, expected JSONB, sample JSONB)`.

**Job** (every 5 min, advisory lock, read-only, `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY` so all checks see one snapshot):

| Code | Check |
|---|---|
| `LEDGER_TX_BALANCED` | Every `ledger.transactions` posted since last run has DR = CR (already enforced by trigger — this is a tripwire). |
| `LEDGER_RUNNING_BALANCE` | For accounts touched since last run, latest `running_balance` = sum of signed entries. |
| `LEDGER_TOTAL_ZERO` | Sum over all accounts of signed balances = 0 (assets = liabilities + equity + revenue − expense). |
| `HOLDS_CONSISTENT` | Each ACTIVE hold: `committed + released <= amount`; HOLDS account balance per user = sum of open hold remainders. |
| `NO_STUCK_HOLDS` | No ACTIVE hold whose order is terminal (`FILLED/CANCELLED/REJECTED/EXPIRED`) for > 5 min. |
| `ESCROW_MATCHES_POSITIONS` | Per binary contract, escrow balance = Σ open long positions × payout (compute from `fill_postings`; tolerance 0). |
| `POSITIONS_MATCH_FILLS` | `position.positions.net_qty` = net of fills per user/ticker up to `last_global_seq` (sampled 1,000 pairs per run, full nightly). |
| `FEES_POSTED` | Σ `fill_fees.fee_micro_usdc` executed = REVENUE:TRADING_FEES balance. |
| `SETTLEMENT_TOTALS` | Completed settlements: Σ payouts = `total_payout_micro_usdc`; event settlements credits = debits. |
| `MARGIN_JOURNAL_DRAINED` | No PENDING margin journal rows older than 5 min. |
| `OUTBOX_DRAINED` | No PENDING outbox rows older than 5 min. |

**API.** `GET /admin/v1/integrity/latest`, `GET /admin/v1/integrity/runs`, `POST /admin/v1/integrity/run` (manual).
**UI.** Check list with pass/fail, sample of offending rows, link to ledger browser. Failure shows on the command center and raises a critical alert (Phase 7).

**Acceptance.** On clean test data all pass; deliberately corrupting a test DB (e.g. orphan hold) makes exactly the matching check fail.

### Step 42. Exposure views — Effort: M

**API.**
- `GET /admin/v1/risk/exposure?by=contract|event|user` → largest positions (`abs(net_qty)`, notional at last price, worst-case loss for binaries = qty × price paid, for futures = qty × band edge distance × tick value).
- `GET /admin/v1/risk/margin?event=` → `risk.event_margin` per user (requirement, posted, worst outcome).
- `GET /admin/v1/risk/near-limits` → users above 80 % of position limit (`refdata.contracts.position_limit_per_user` or `risk.contract_position_limits`) or of daily loss limit.

### Step 43. Margin shadow log — Effort: S

**API.** `GET /admin/v1/risk/shadow?violation_only=true&from=` → `risk.margin_shadow_log` with strategy tag; daily counts chart. This is the production gate for cross margin (two weeks with zero violations).

### Step 44. What-if stress test — Effort: L

**API.** `POST /admin/v1/risk/stress` `{shocks:[{event_ticker|underlying, move: "-20%" | "value": x}]}` → per user and total: PnL change on futures (qty × Δprice × tick value), binary outcomes flipped where strikes are crossed, users whose losses exceed cash, platform exposure if any house account holds positions. Uses the same domain functions as Step 36.

**Release 4 checklist (with Phase 7):** integrity checks green for 7 days on staging.

---

## Phase 7 — Alerts and reports

### Step 45. Alert rules engine — Effort: L

**Data (000033).**
```sql
admin.alert_rules (rule_id, code TEXT, name, enabled BOOL, severity info|warning|critical,
                   params JSONB, channels TEXT[], cooldown_minutes INT, created_by, updated_at)
admin.alerts (alert_id, rule_id, status FIRING|ACKNOWLEDGED|RESOLVED, title, detail JSONB,
              first_fired_at, last_fired_at, acknowledged_by, acknowledged_at, resolved_at)
```
**Built-in rule codes** (params in brackets):
`SERVICE_DOWN` [service, for_seconds], `BACKLOG_AGE` [outbox, max_age_s], `CONSUMER_LAG` [max_seq_gap], `INTEGRITY_FAILED`, `OPEN_PAST_CLOSE` [grace_minutes], `RESOLUTION_OVERDUE` [hours_after_expected], `SETTLEMENT_FAILED`, `TEMPLATE_FAILING`, `VOLUME_SPIKE` [ticker|all, multiple_of_7d_avg], `PRICE_JUMP` [ticks, window_minutes], `LARGE_POSITION` [notional_micro], `LARGE_CREDIT`, `FAILED_LOGINS` [count, window], `EXCHANGE_NOT_OPEN` (unexpected mode), `SHADOW_VIOLATION`, `SURVEILLANCE_HIT` (Phase 8).

**Job** (every 60 s): evaluate enabled rules; open/refresh/resolve alerts; respect cooldown; deliver on state change only.

**API.** `GET /admin/v1/alerts?status=`, `POST /admin/v1/alerts/{id}/ack`, CRUD `/admin/v1/alert-rules` (OPERATOR), `POST /admin/v1/alert-rules/{id}/test`.

### Step 46. Alert delivery — Effort: M

Channels: in-panel (badge + list, polled every 15 s), email (SMTP), Slack (incoming webhook). Message: title, severity, one-line detail, link to the panel screen. Never include user emails or balances in Slack messages — link instead.

**Acceptance.** Stopping `order-router` sends one Slack message, not one per minute; restarting resolves it and posts a resolution message.

### Step 47. Scheduled reports — Effort: M

**Data (000033).** `admin.report_schedules (id, report_code, cron, recipients TEXT[], params JSONB, enabled, last_sent_at)`, `admin.report_runs (id, schedule_id, generated_at, file_name, content BYTEA, status)`.
**Reports:** `DAILY_SUMMARY` (users, volume, fees, listings, settlements, incidents), `WEEKLY_BUSINESS`, `SETTLEMENT_REPORT` (per event: value, source, payouts), `USER_STATEMENT` (per user period statement — on demand), `MM_PERFORMANCE` (Phase 9).
**Format:** HTML email body + CSV attachments (PDF later if needed).
**API.** CRUD schedules, `POST /admin/v1/reports/{code}/generate` (on demand, returns file), `GET /admin/v1/report-runs`.

---

## Phase 8 — Surveillance and compliance

### Step 48. Trade reconstruction (book replay) — Effort: XL

**Goal.** Show the order book of any contract at any past moment, and step through events.

**Backend.** Rebuild from `orders.orders` (created_at, price, count, side/action, status changes) and `orders.fills` (global/contract sequence):
- Need order lifecycle timestamps: today `orders.orders` keeps only the latest state. Add **`orders.order_events`** (migration 000034): `(order_id, ticker, event_type NEW|FILL|CANCEL|EXPIRE|AMEND|REJECT, qty_delta, price_ticks, remaining, global_seq NULL, occurred_at)` written by the existing `orders.notify_order_event` trigger (extend it to also `INSERT` a row). **This must ship early (move to Phase 1 if possible) — replay only works from the day it starts.**
- Replay = apply events up to timestamp T for the ticker; cross-check final state with `admin.book_snapshots`.

**API.** `GET /admin/v1/replay/{ticker}?at=` (book at T), `GET /admin/v1/replay/{ticker}/events?from=&to=` (event stream for the step-through player).
**UI.** Book ladder + timeline scrubber + event list; export as CSV for regulators.

### Step 49. Surveillance detectors — Effort: L

**Job** (every 15 min + nightly full pass), writes `admin.surveillance_hits (hit_id, detector, ticker, user_ids TEXT[], score NUMERIC, detail JSONB, window_start, window_end, status NEW|REVIEWED|ESCALATED|DISMISSED, case_id NULL)`.

| Detector | Logic (first version) |
|---|---|
| `SELF_TRADE` | `maker_user_id = taker_user_id` (should be impossible with STP — tripwire). |
| `LINKED_ACCOUNTS` | Fills between users sharing signup/last IP or device (Step 8 data). |
| `WASH_PATTERN` | Pair of users trading back and forth in the same ticker with net position change ≈ 0 over a window. |
| `CONCENTRATION` | One user > X % (default 30 %) of open interest in a contract. |
| `VOLUME_SPIKE` | Hourly volume > N × trailing 7-day hourly average. |
| `PRE_RESOLUTION` | Large position change within T hours before `expected_resolution_at` that ends profitable. |
| `SPOOFING_LITE` | Large orders cancelled within seconds repeatedly near the touch (needs `order_events`). |
| `BOT_ANOMALY` | Bot users outside configured size/price behaviour. |

**API.** `GET /admin/v1/surveillance/hits?detector=&status=`, `PATCH /admin/v1/surveillance/hits/{id}`.

### Step 50. Case management — Effort: M

**Data (000034).** `admin.cases (case_id, title, status OPEN|INVESTIGATING|CLOSED_NO_ACTION|CLOSED_ACTION|REPORTED, user_ids TEXT[], tickers TEXT[], assigned_to UUID, decision TEXT, created_by, created_at, closed_at)`, `admin.case_items (case_id, kind HIT|FILL|ORDER|NOTE|FILE, ref TEXT, body TEXT, added_by, added_at)`.
**API/UI.** Open a case from a hit, user or trade; add items; assign; close with decision; export case pack (CSV + JSON).

### Step 51. KYC review and screening — Effort: L (depends on chosen KYC vendor)

**Data (000035).** `compliance.kyc_profiles (user_id PK, level 0..3, status NONE|PENDING|APPROVED|REJECTED|EXPIRED, vendor, vendor_ref, country, dob_year, pep BOOL, sanctions_hit BOOL, reviewed_by, reviewed_at, expires_at)`, `compliance.screening_runs`.
**Backend.** Vendor webhook endpoint (signature-verified) updates profiles; approved level updates `risk.user_limits.kyc_tier`. Nightly re-screening against sanctions lists via vendor API.
**UI.** Review queue, document viewer (vendor-hosted links, no document storage in our DB), decision with reason.
**Note.** Choose vendor first (section 18). Store the minimum PII.

### Step 52. Jurisdiction rules — Effort: M

**Data (000035).** `compliance.geo_rules (id, scope PLATFORM|CATEGORY|SERIES|CONTRACT, scope_value TEXT, countries TEXT[], action BLOCK_TRADING|BLOCK_VIEW|ALLOW_ONLY, reason, created_by)`.
**Backend.** gw-rest loads rules every 60 s; `submit_order` (and batch/amend) checks the request country (edge header) and the user's KYC country; rejects with `REGION_RESTRICTED`. Public market list hides `BLOCK_VIEW` markets for that country.
**Seed rules from the workbook flags** (e.g. India geo-fence on regional contracts until counsel clears — confirm with legal before enabling).
**Builder check** `REGION_RESTRICTED` (Step 23) warns when listing into a restricted scope.

### Step 53. Data licence tracking — Effort: S

**Data (000035).** `compliance.data_licences (licence_id, provider, product, status ACTIVE|PENDING|EXPIRED, starts_at, ends_at, document_url, notes)`, `compliance.contract_licences (ticker_pattern TEXT, licence_id)` (patterns like `SX-SPX-%`).
**Builder check** `LICENCE_MISSING` blocks OPEN for contracts matching a pattern whose licence is not ACTIVE. Alert 30 days before expiry.
Providers from the workbook: S&P DJI, Nasdaq, Nikkei, ICE / ICE Endex, CF Benchmarks, Pyth, LBMA, JMA data terms.

### Step 54. Record retention exports — Effort: M

**API.** `POST /admin/v1/exports` `{scope: user|contract|event|period, id, from, to}` → background job builds a ZIP (CSV per table: orders, order_events, fills, ledger entries, positions, settlements, audit) with a manifest and SHA-256; stored for download for 7 days. OWNER only, audited.
**Policy.** Document retention periods in `SECURITY_AND_OPERATIONS.md` (e.g. trading records 7 years — confirm with DFSA counsel).

**Release 5 checklist (with Phase 9).**

---

## Phase 9 — Growth and market quality

### Step 55. Market maker programme — Effort: L

**Data (000036).**
```sql
admin.mm_tiers (tier_id, name, max_spread_ticks, min_size, min_uptime_pct, rebate_bps, fee_discount_bps)
admin.mm_accounts (user_id PK, tier_id, markets TEXT[] /* ticker patterns */, starts_at, ends_at, status)
admin.mm_scores_daily (user_id, score_date, ticker, uptime_pct, avg_spread_ticks, avg_depth,
                       time_at_touch_pct, volume_micro, obligation_met BOOL, PRIMARY KEY (user_id, score_date, ticker))
```
**Job** (nightly, from `admin.book_snapshots` + resting orders in `order_events`): for each MM and assigned market compute per-minute whether they had a two-sided quote within max spread and min size → uptime; spread; depth; time at best price.
**Rebates.** Feed `obligation_met` days into the existing maker incentive job (`order-router/src/incentives.rs`) via a per-user bps override table instead of the global `MAKER_INCENTIVE_BPS`.
**UI.** MM list, scorecards, monthly statement.

### Step 56. Liquidity health and quote gate — Effort: M

**Data (000036).** `admin.book_quality_daily (ticker, day, avg_spread, median_spread, avg_top_size, pct_minutes_two_sided, pct_minutes_within_gate)`.
**Quote gate** (from the workbook): spread ≤ 1–3 ¢ and top size ≥ the workbook's `min_top_size`; store per-contract gate params in `settlement_rule.workbook.quote_gate` or a small table.
**UI.** Market quality table sorted worst first — "needs a market maker".

### Step 57. External price comparison — Effort: L

**Data (000036).** `admin.external_refs (ticker, venue KALSHI|POLYMARKET, external_id, mapping_note, enabled)` (seed from `settlement_rule.workbook.reference_id`), `admin.external_prices (ticker, venue, taken_at, bid, ask, last)`.
**Job.** Poll public venue APIs every 5 min for mapped markets (respect their terms of use and rate limits; put behind a feature flag).
**UI.** Side-by-side mid prices, gap in cents, basis notes; alert on gaps > X.
**Caveat.** The workbook notes several contracts differ in source or timing from the reference venue — show the basis warning next to the gap, never auto-hedge.

### Step 58. Fee schedule editing and per-user tiers — Effort: L

**Data (000036).** `admin.fee_schedules (id, taker_fee_bps, maker_fee_bps, maker_incentive_bps, effective_at, created_by, approved_by)`, `admin.user_fee_overrides (user_id, taker_fee_bps, maker_fee_bps, starts_at, ends_at, reason)`.
**Backend change (order-router + gw-rest).** `FeeSchedule::current()` currently reads constants/env. Add a DB-backed loader refreshed every 30 s (latest schedule with `effective_at <= now()`), falling back to the constants if the table is empty. Per-user override applied when planning fees (`posting.rs`). Bounds: `MAX_FEE_BPS` still enforced.
**Approval.** Fee changes require a second OWNER (Step 37 `FEE_CHANGE`). Changes take effect at a future `effective_at`, announced via Step 34.
**Public.** `GET /v1/fees` already exists — it must read the same source.

### Step 59. Promotional credits — Effort: M

**Data (000036).** `admin.promotions (promo_id, name, amount_micro_usdc, expires_after_days, budget_micro_usdc, eligibility JSONB, status)`, `admin.promo_grants (promo_id, user_id, granted_at, amount, expires_at, clawed_back_at, ledger_tx_id)`.
**Ledger.** New house account `EXPENSE:PROMOTIONS`; grants post via ledger gRPC (a promo-specific reason code). Expiry claw-back only of unused promo balance — needs a decision on how to track promo vs real cash (section 18).
**Reporting.** Cost, users granted, % who traded after, volume generated.

### Step 60. Analytics, second pass — Effort: L

**Data.** Daily rollups to keep analytics fast: `admin.daily_platform_stats`, `admin.daily_user_stats (user_id, day, fills, volume, fees, pnl_realized)`, `admin.daily_market_stats` — built by a nightly job (and today's partial row on demand).
**API/UI.**
- Retention cohorts (signup week × weeks since signup, % who traded).
- Funnel: visited → signed up → funded → first trade → 5th trade (uses `admin.web_events` + users + ledger + fills).
- Churn list (traded before, inactive 14/30 days) with export for outreach.
- Market conversion: market views → trade ticket opens → orders → fills per ticker.
- Web vs API vs WebSocket adoption; country breakdown; device breakdown.
- Search terms with no results (demand signal for new contracts → link to "create contract").

### Step 61. Content controls — Effort: M

**Data (000036).** `admin.content_overrides (ticker PK, short_title, display_title, why_now, featured BOOL, trending_pin INT NULL, hidden BOOL, logo_url, updated_by, updated_at)`.
**Backend.** gw-rest merges overrides into market list/detail responses (cached 30 s). Discover featured card: first `featured=true` OPEN market, else current FOMC logic.
**Logos.** Upload SVG (sanitised server-side — strip scripts/foreign objects) to object storage or `admin.assets` table; served by gw-rest.

---

## Phase 10 — Operator usability and environment controls

### Step 62. Saved views and custom dashboards — Effort: M
`admin.saved_views (id, operator_id, screen, name, filters JSONB, columns JSONB, shared BOOL)`; `admin.dashboards (id, operator_id, name, layout JSONB)` built from existing chart endpoints.

### Step 63. View as user (read-only) — Effort: M
Admin-svc endpoint returns exactly what the public API returns for that user (portfolio, orders, balance) by calling the same SQL; the admin UI renders it with the public card components. **No token minting for real user sessions.** Every view is audited (`user.view_as`).

### Step 64. Bot, demo and feature-flag controls — Effort: M
- Bots: `admin.settings` keys `bots.count`, `bots.interval_ms`, `bots.tickers`, `bots.enabled` read by `trade-bots` every 30 s (small change in `services/trade-bots`), plus a "top up bots" button that runs the `ops/topup_bots.sh` logic via ledger credits.
- Demo reset: only when `ENVIRONMENT=demo`; wraps `migrations/proposals/demo_reset.sh` steps; typed confirmation; OWNER.
- Feature flags: `admin.feature_flags (key, enabled, rollout JSONB, updated_by)`; services read with a shared helper in `sarvex-runtime` (refresh 30 s). Start with `PORTFOLIO_MARGIN_ENABLED`, `MARGIN_SHADOW_LOG_ENABLED`, telemetry, external price polling.

### Step 65. Incident log and status page — Effort: M
`admin.incidents (id, title, severity, status INVESTIGATING|IDENTIFIED|MONITORING|RESOLVED, started_at, resolved_at, public BOOL)`, `admin.incident_updates`. Public `GET /v1/status` in gw-rest for a status page; link alerts to incidents.

### Step 66. Two-factor login and IP allow-list — Effort: M
TOTP (RFC 6238) with recovery codes (`admin.operators` add `totp_secret_encrypted`, `totp_enabled`, `recovery_codes_hash[]`); secret encrypted with `ADMIN_TOTP_KEY`. Optional `ADMIN_IP_ALLOWLIST` (CIDRs) checked in a middleware. Move this to Phase 0 if the panel is internet-facing.

---

## 17. Testing, deployment and operations

### 17.1 Tests

| Level | What | How |
|---|---|---|
| Unit | Builder validation, payoff conversion, ticker date parser, template expansion (DST, month end, leap day), role matrix, fee/payout maths in `sarvex-domain` | `cargo test -p admin-svc`, `-p sarvex-domain` |
| Integration | Every endpoint against a real Postgres with migrations + seeds + a fixture data set | `#[sqlx::test]` or a docker Postgres in CI; follow the `*_it.rs` pattern used by order-router/settlement |
| Analytics correctness | Each KPI compared with an independent hand-written SQL query on the fixture | Fixture generator script in `services/admin-svc/tests/fixtures/` (synthetic users, fills, fees, positions, balances) |
| End-to-end | List contract via panel → place order via gw-rest → close → propose → approve → settle → integrity checks pass | Script in `ops/admin_e2e.sh` using the local compose stack |
| Frontend | Lint, build, component tests for formatters (money, ticks, futures display) | `npm run lint/build/test --prefix admin` |
| Load | Analytics endpoints with 10 M fills; usage counter overhead on `services/loadtest` | must keep order p99 unchanged |

CI: add `admin-svc` to `make check/test`, and an `admin` frontend job.

### 17.2 Migrations in this plan

| Migration | Phase | Content |
|---|---|---|
| `000028_admin_panel` | 0 | operators, audit log, settings, templates, runs, usage daily, indexes (**written**) |
| `000029_tracking` | 1 | user IP/country columns, ws sessions, web events, book snapshots, api errors daily |
| `000030_admin_actions` | 3–4 | import sessions, market request review columns, user notes, api_keys.updated_at, announcements |
| `000031_settlement_workflow` | 5 | source calendar, approvals, evidence, settlement notices, disputes |
| `000032_integrity` | 6 | integrity runs/results |
| `000033_alerts_reports` | 7 | alert rules, alerts, report schedules/runs |
| `000034_surveillance` | 8 | order events (+ trigger change), surveillance hits, cases |
| `000035_compliance` | 8 | KYC profiles, screening, geo rules, data licences |
| `000036_growth` | 9 | MM tiers/accounts/scores, book quality, external refs/prices, fee schedules, promotions, content overrides, daily rollups |
| `000037_operator_tools` | 10 | saved views, dashboards, feature flags, incidents, TOTP columns |

Rules: additive only; `IF NOT EXISTS` everywhere; indexes on live tables `CONCURRENTLY`; every migration has a `.down.sql`; add each to `migrations/run.sh` in order.

### 17.3 Deployment

- admin-svc in `services/docker-compose.yml` (Step 2); image built by the shared `services/Dockerfile`.
- `admin/` built to static files; serve from the same host as the existing frontend under a separate hostname (`admin.sarvaex.com`), or from the EC2 host behind nginx with IP allow-list / VPN. Do not add a new hosting provider without checking the current setup (`agent.md`).
- Secrets (`ADMIN_JWT_SECRET`, bootstrap password, SMTP, Slack webhook, TOTP key) in the EC2 secret store / env — never in the repo or `agent.md`.
- Remove `ADMIN_BOOTSTRAP_PASSWORD` from the environment after the first OWNER exists.

### 17.4 Observability of the panel itself

- admin-svc `/metrics`: request latency per route, job durations and last success time per job, scheduler contracts created, integrity check status.
- Each background job logs one line per run with counts; failures go to alerts (`JOB_STALE` rule: job not succeeded for 3 intervals).

---

## 18. Open decisions

Decide these before the phase that needs them.

| # | Decision | Needed by | Recommendation |
|---|---|---|---|
| 1 | Panel access: VPN, IP allow-list, or internet + 2FA | Phase 0 | Separate hostname + IP allow-list now; 2FA in Phase 0 if internet-facing |
| 2 | Who are the first OWNERs and OPERATORs | Phase 0 | 2 OWNERs minimum (two-person approval needs two) |
| 3 | Edge headers for client IP and country (Cloudflare? nginx?) | Phase 1 | Confirm on EC2 before Step 8 |
| 4 | Telemetry consent and what search text may be stored | Phase 1 | Store query length/result count only until privacy policy updated |
| 5 | Series naming for admin-created contracts | Phase 3 | `SX-AUTO-*`, `XLSX-IMPORT-*`; never the seed series |
| 6 | Turn on auto-close in production? | Phase 3 | Yes for new admin-listed contracts; review preview for seeded demo contracts first |
| 7 | Cancelling a contract that has positions (refund at entry price?) | Phase 3/5 | Block in panel until a refund flow is specified with legal |
| 8 | Review window length and auto-settle | Phase 5 | 30 min (from workbook), auto-settle off at first |
| 9 | Credit cap requiring second OWNER | Phase 4 | 100,000 USDC per call |
| 10 | KYC/screening vendor | Phase 8 | Pick before Step 51 |
| 11 | Retention periods | Phase 8 | Confirm with DFSA counsel |
| 12 | India geo-fence scope | Phase 8 | Legal sign-off before enabling rules |
| 13 | External venue polling (terms of use) | Phase 9 | Check Kalshi/Polymarket API terms first |
| 14 | Promo credits: separate balance or plain cash | Phase 9 | Separate ledger sub-account `LIAB:USER:{id}:PROMO` |

---

## 19. Appendices

### Appendix A — Migration `000028_admin_panel.up.sql` (written, tested locally)

```sql
-- Admin panel (admin-svc): operator accounts, an audit trail of every operator action,
-- automated contract listing, and per-user gateway usage for analytics.
--
-- Additive only. Nothing here changes how orders, fills, the ledger or settlement work.

CREATE EXTENSION IF NOT EXISTS pgcrypto;
CREATE SCHEMA IF NOT EXISTS admin;

-- ---------------------------------------------------------------- operators

-- People who can sign in to the admin panel. Separate from auth.users on purpose: a trader
-- account can never become an operator by accident, and operator sessions are signed with a
-- different secret (ADMIN_JWT_SECRET).
--   OWNER     everything, including operator management and balance credits
--   OPERATOR  contracts, listings, users, exchange controls
--   ANALYST   read-only
CREATE TABLE IF NOT EXISTS admin.operators (
  operator_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  email TEXT NOT NULL,
  email_normalized TEXT NOT NULL UNIQUE,
  display_name TEXT NOT NULL DEFAULT '',
  role TEXT NOT NULL CHECK (role IN ('OWNER', 'OPERATOR', 'ANALYST')),
  password_hash TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'DISABLED')),
  failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK (failed_attempts >= 0),
  locked_until TIMESTAMPTZ,
  last_login_at TIMESTAMPTZ,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Append-only record of what operators did.
CREATE TABLE IF NOT EXISTS admin.audit_log (
  audit_id BIGSERIAL PRIMARY KEY,
  operator_id UUID,
  operator_email TEXT NOT NULL DEFAULT '',
  action TEXT NOT NULL,
  target_type TEXT NOT NULL DEFAULT '',
  target_id TEXT NOT NULL DEFAULT '',
  detail JSONB NOT NULL DEFAULT '{}',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_created ON admin.audit_log (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_audit_target ON admin.audit_log (target_type, target_id, created_at DESC);

CREATE OR REPLACE FUNCTION admin.reject_audit_mutation() RETURNS trigger AS $$
BEGIN
  RAISE EXCEPTION 'admin.audit_log is append-only';
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_admin_audit_no_update ON admin.audit_log;
DROP TRIGGER IF EXISTS trg_admin_audit_no_delete ON admin.audit_log;
CREATE TRIGGER trg_admin_audit_no_update BEFORE UPDATE ON admin.audit_log FOR EACH ROW EXECUTE FUNCTION admin.reject_audit_mutation();
CREATE TRIGGER trg_admin_audit_no_delete BEFORE DELETE ON admin.audit_log FOR EACH ROW EXECUTE FUNCTION admin.reject_audit_mutation();

-- ---------------------------------------------------------------- settings

CREATE TABLE IF NOT EXISTS admin.settings (
  key TEXT PRIMARY KEY,
  value JSONB NOT NULL,
  updated_by TEXT NOT NULL DEFAULT '',
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- listing_scheduler_enabled: run enabled listing templates on their schedule.
-- auto_close_expired: move OPEN contracts to CLOSED once close_at has passed. Off by default:
-- the demo catalog has close times in the past and is kept OPEN on purpose.
INSERT INTO admin.settings (key, value) VALUES
  ('listing_scheduler_enabled', 'true'::jsonb),
  ('auto_close_expired', 'false'::jsonb)
ON CONFLICT (key) DO NOTHING;

-- ---------------------------------------------------------------- automated listing

-- A template describes a rolling series (for example a daily Bitcoin strike ladder plus its
-- co-expiring future). The scheduler keeps `lead` future periods listed at all times. The
-- shape of `spec` is validated by admin-svc (listing.rs, TemplateSpec).
CREATE TABLE IF NOT EXISTS admin.listing_templates (
  template_id BIGSERIAL PRIMARY KEY,
  name TEXT NOT NULL,
  enabled BOOLEAN NOT NULL DEFAULT TRUE,
  spec JSONB NOT NULL,
  last_run_at TIMESTAMPTZ,
  last_error TEXT,
  created_by TEXT NOT NULL DEFAULT '',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- One row per listing batch, whatever started it.
CREATE TABLE IF NOT EXISTS admin.listing_runs (
  run_id BIGSERIAL PRIMARY KEY,
  template_id BIGINT REFERENCES admin.listing_templates(template_id) ON DELETE SET NULL,
  source TEXT NOT NULL CHECK (source IN ('SCHEDULER', 'MANUAL', 'TEMPLATE', 'IMPORT', 'REQUEST', 'AUTO_CLOSE')),
  operator_email TEXT NOT NULL DEFAULT '',
  created_count INTEGER NOT NULL DEFAULT 0,
  skipped_count INTEGER NOT NULL DEFAULT 0,
  error_count INTEGER NOT NULL DEFAULT 0,
  created JSONB NOT NULL DEFAULT '[]',
  skipped JSONB NOT NULL DEFAULT '[]',
  errors JSONB NOT NULL DEFAULT '[]',
  started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  finished_at TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_admin_listing_runs_started ON admin.listing_runs (started_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_listing_runs_template ON admin.listing_runs (template_id, started_at DESC);

-- ---------------------------------------------------------------- usage

-- Authenticated gateway requests per user, per UTC day and credential type (JWT, API_KEY,
-- DEMO). gw-rest counts in memory and flushes every few seconds (admin_sync.rs), so the order
-- path never waits on this table.
CREATE TABLE IF NOT EXISTS admin.user_usage_daily (
  user_id TEXT NOT NULL,
  usage_date DATE NOT NULL,
  auth_method TEXT NOT NULL CHECK (auth_method IN ('JWT', 'API_KEY', 'DEMO')),
  request_count BIGINT NOT NULL DEFAULT 0 CHECK (request_count >= 0),
  first_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  last_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, usage_date, auth_method)
);
CREATE INDEX IF NOT EXISTS idx_admin_usage_date ON admin.user_usage_daily (usage_date);

-- ---------------------------------------------------------------- read paths

-- Exchange-wide time-range reads for analytics. CONCURRENTLY so live tables are not blocked
-- (same as 000019/000020/000022).
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_fills_created_at ON orders.fills (created_at);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_orders_created_at ON orders.orders (created_at);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_auth_users_created_at ON auth.users (created_at);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_auth_audit_type_created ON auth.audit_events (event_type, created_at);
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_market_requests_status ON refdata.market_requests (status, created_at DESC);
```

Down migration `000028_admin_panel.down.sql`:

```sql
DROP INDEX IF EXISTS refdata.idx_market_requests_status;
DROP INDEX IF EXISTS auth.idx_auth_audit_type_created;
DROP INDEX IF EXISTS auth.idx_auth_users_created_at;
DROP INDEX IF EXISTS orders.idx_orders_created_at;
DROP INDEX IF EXISTS orders.idx_fills_created_at;
DROP SCHEMA IF EXISTS admin CASCADE;
```

`migrations/run.sh` — add after the `000027` line:

```sh
run_sql /migrations/000028_admin_panel.up.sql
```

### Appendix B — Reference SQL

Traded notional and fees per day (exclude bots):

```sql
SELECT date_trunc('day', f.created_at) AS day,
       count(*) AS fills,
       sum(CASE WHEN c.kind = 'BINARY' THEN f.price_ticks::numeric * f.count * 10000
                ELSE f.price_ticks::numeric * f.count * c.tick_value_micro END) AS volume_micro,
       sum(f.maker_fee_micro_usdc + f.taker_fee_micro_usdc) AS fees_micro
FROM orders.fills f
JOIN refdata.contracts c ON c.ticker = f.ticker
WHERE f.created_at >= now() - interval '30 days'
  AND NOT (f.maker_user_id LIKE 'u_bot_%' AND f.taker_user_id LIKE 'u_bot_%')
GROUP BY 1 ORDER BY 1;
```

Per-user legs (both sides of each fill):

```sql
WITH legs AS (
  SELECT maker_user_id AS user_id, ticker, count, price_ticks, created_at FROM orders.fills
  UNION ALL
  SELECT taker_user_id, ticker, count, price_ticks, created_at FROM orders.fills
)
SELECT date_trunc('day', created_at) AS day, count(DISTINCT user_id) AS active_traders
FROM legs
WHERE created_at >= now() - interval '30 days' AND user_id NOT LIKE 'u_bot_%'
GROUP BY 1 ORDER BY 1;
```

Open interest per contract:

```sql
SELECT ticker, sum(net_qty) FILTER (WHERE net_qty > 0) AS open_interest
FROM position.positions GROUP BY ticker;
```

Returning JSON straight from Postgres (pattern for admin-svc list endpoints):

```sql
SELECT COALESCE(json_agg(t), '[]'::json)
FROM ( /* the query, with LIMIT/OFFSET and whitelisted ORDER BY */ ) t;
```

### Appendix C — Example ContractDraft (binary + future pair)

```json
{
  "series": {"series_ticker": "SX-AUTO-CPI", "title": "US CPI monthly"},
  "event": {"event_ticker": "XEV-USCPIYOY-26NOV", "series_ticker": "SX-AUTO-CPI",
            "title": "US CPI-U YoY for November 2026",
            "expected_resolution_at": "2026-12-10T13:30:00Z", "outcome_divider": 100, "outcome_step": 10},
  "contracts": [
    {"ticker": "SX-USCPIYOY-26NOV-T3.4", "kind": "BINARY",
     "question": "Will US CPI-U (NSA) year-on-year inflation for November 2026 be above 3.4%?",
     "close_at": "2026-12-10T13:29:00Z", "expected_resolution_at": "2026-12-10T13:30:00Z",
     "settlement_source": "US Bureau of Labor Statistics (bls.gov/cpi)",
     "payoff": {"above": {"strike": "3.4", "inclusive": false}},
     "max_order_size": 100000, "position_limit_per_user": 250000, "state": "OPEN",
     "meta": {"category": "Economics", "subcategory": "US inflation – CPI year-on-year",
              "region": "Global", "pair_id": "AUTO-CPI-26NOV", "priority": "P1",
              "short_title": "US CPI above 3.4%?", "encoding": {"divider": 100, "decimals": 2, "suffix": "¢"}}},
    {"ticker": "SXF-USCPIYOY-26NOV", "kind": "SCALAR",
     "underlying": "US CPI-U NSA 12-month % change for November 2026 (first release)",
     "tick_size": 1, "min_price_ticks": 1, "max_price_ticks": 1000,
     "divider": 100, "multiplier_micro_per_display_unit": 100000000,
     "close_at": "2026-12-10T13:29:00Z", "expected_resolution_at": "2026-12-10T13:30:00Z",
     "settlement_source": "US Bureau of Labor Statistics (bls.gov/cpi)",
     "max_order_size": 100000, "position_limit_per_user": 250000, "state": "OPEN",
     "meta": {"category": "Economics", "pair_id": "AUTO-CPI-26NOV", "priority": "P1",
              "short_title": "US CPI YoY (futures)", "encoding": {"divider": 100, "decimals": 2, "suffix": "%"}}}
  ]
}
```
Resulting binary `payoff_rule`: `{"type":"range","lo":341,"hi":null,"outcome_divider":100}`. Future `tick_value_micro` = 100,000,000 / 100 = 1,000,000.

### Appendix D — Example listing template (BTC daily ladder + future)

```json
{
  "series": {"series_ticker": "SX-AUTO-BTCD", "title": "Bitcoin daily 17:00 ET"},
  "meta": {"category": "Crypto", "subcategory": "Bitcoin – daily price threshold", "region": "Global", "priority": "P1"},
  "schedule": {"every": "DAILY", "close_time": "16:59", "timezone": "America/New_York", "weekdays": [1,2,3,4,5,6,7]},
  "lead": 3,
  "resolution_delay_minutes": 1,
  "settlement_source": "CF Benchmarks BRTI, 60-second average ending 17:00 ET",
  "event": {"ticker": "XEV-BTCD-{DATE}", "title": "Bitcoin at 17:00 ET on {DATE_LONG}"},
  "binary": {
    "ticker": "SX-BTCD-{DATE}H17-T{STRIKE}",
    "question": "Will Bitcoin be at or above ${STRIKE_FMT} at 17:00 ET on {DATE_LONG}?",
    "comparator": ">=", "outcome_divider": 1,
    "strikes": ["76000", "78000", "80000", "82000", "84000"],
    "max_order_size": 100000, "position_limit_per_user": 250000
  },
  "future": {
    "ticker": "SXF-BTCD-{DATE}H17",
    "underlying": "60-s average BRTI (US$) ending 17:00 ET, {DATE_LONG}",
    "tick_size": 100, "min_price_ticks": 20000, "max_price_ticks": 120000,
    "divider": 1, "multiplier_micro_per_display_unit": 10000,
    "encoding": {"divider": 1, "decimals": 0, "prefix": "$", "compact_thousands": true}
  },
  "initial_state": "OPEN"
}
```
Note: strikes are a fixed list. A later improvement can centre the ladder on the latest reference price (external price feed, Step 57) — keep that behind an explicit option.

### Appendix E — Workbook column mapping (import, Step 25)

| Draft field | `1_Standard_Contracts` column | `2_Regional_Retail_Contracts` column |
|---|---|---|
| pair_id | Pair ID | Pair ID |
| leg → kind | Leg (`Binary` → BINARY, `Futures` → SCALAR) | Leg |
| ticker | SarvaeX Ticker | SarvaeX Ticker |
| category | Category | Category (normalise: "Economics – central bank" → Economics) |
| subcategory | Sub-category | — |
| region | `Global` | Region |
| short_title | — | Website title (short) |
| question / underlying | Contract question (Binary) / Underlying (Futures) | Website question (Binary) / Underlying (Futures) |
| why_now | — | Why now – topic driver |
| close time hint | Expiry / Last trading time | Expiry / Last trading time |
| resolution hint | Settlement / Resolution time | Settlement / Resolution time |
| settlement_source | Oracle / Source Agency | Oracle / Source Agency |
| priority | Launch priority / Next step | Priority / Readiness |
| meta.extra.workbook | all other columns (structure, payoff formula, tick terms, multiplier terms, resolution criteria, fallback, documentation, hedge link, liquidity, reference platform/id, activity, bid/ask, spread, min top size, quote gate, integrity flags, topic ref) | same |

The extra columns are stored under `settlement_rule.workbook` with the same key names the seed uses (`payoff_formula`, `tick_terms`, `multiplier_terms`, `resolution_criteria`, `oracle_source`, `fallback`, `documentation`, `hedge_link`, `liquidity`, `priority`, `short_title`, `integrity_flags`, `why_now`, `topic_ref`, `reference_platforms`, `reference_id`, `activity`, `activity_unit`, `best_bid`, `best_ask`, `spread`, `min_top_size`, `quote_gate`, `expiry`, `settlement_time`, `structure`).

### Appendix F — Local development

```bash
# backend stack (EC2 or a machine with enough memory)
export ADMIN_JWT_SECRET=$(openssl rand -hex 32)
export ADMIN_BOOTSTRAP_EMAIL=you@sarvaex.com ADMIN_BOOTSTRAP_PASSWORD='change-me-now-123'
docker compose -f services/docker-compose.yml up --build -d postgres refdata-migrate refdata-svc ledger-svc oracle-svc settlement-svc admin-svc

# admin frontend
cd admin && npm install && VITE_ADMIN_API_URL=http://localhost:18070 npm run dev   # http://localhost:5174

# checks
cd services && cargo fmt --all -- --check && cargo clippy -p admin-svc --all-targets -- -D warnings && cargo test -p admin-svc
npm run lint --prefix admin && npm run build --prefix admin
```
