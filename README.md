# Sarvex

Sarvex contains the existing frontend and a Rust rebuild of the backend.

## Layout

- `frontend/` - existing Vite frontend.
- `services/` - new Rust backend workspace.
- `proto/` - frozen protobuf contracts used by the Rust services and C++ matching engine.
- `third_party/liquibook/` - Liquibook source used by `services/me-core`.
- `planning.md` - implementation roadmap.
- `milestone_updates.md` - completed milestone notes.
- `services/admin-svc/` - the operator admin API (separate from the trader API); its screens are in `frontend/src/AdminApp.jsx`, served at `/admin`.
- `ADMIN_PANEL_PLAN.md` - the 66-step admin panel plan (local planning document).

The Rust backend preserves the existing service boundaries and uses the frozen protobuf contracts as its internal API reference.

## Phase 01

From the repository root:

```bash
docker build -f services/refdata-svc/Dockerfile .
```

The local Rust toolchain is required for native development. The current phase implements the refdata service and public market listing/detail endpoints without changing the frontend.

## Admin panel

An owners-and-operators console at `/admin`. It has its own service (`admin-svc`), its own sign-in (password plus optional two-factor, optional IP allow-list) and an append-only audit log. Roles: `OWNER`, `OPERATOR`, `ANALYST` (read-only).

Progress against `ADMIN_PANEL_PLAN.md`: **steps 1-24 done, 25-66 not started** (two-factor login and the IP allow-list, step 66, are also done).

| Phase | Steps | What it gives you | Status |
|---|---|---|---|
| 0 Foundation | 1-5 | Service, sign-in and roles, audit log, UI shell | Done |
| 1 Tracking | 6-12 | Login events, request usage, instant suspension, page tracking, order-book snapshots, error counters | Done (country stays empty until a GeoIP source is added) |
| 2 See everything | 13-21 | Overview with activity feed and alerts, system health, contract catalog and detail, user directory and profile, orders and trades, settlements, ledger, analytics, audit log viewer, global search | Done, read-only (not yet: live matching-engine book, RFQ list, events and series pages) |
| 3 Contracts | 22-24 | One shared contract builder, pre-listing quality checks, the Create contracts form | Done |
| 3 Contracts | 25-28 | Workbook import, rolling templates and scheduler, market requests, open/halt/close controls | Not started |
| 4-10 | 29-65 | User actions, exchange controls, fund credits, resolution and settlement, integrity checks, alerts, surveillance, growth tools | Not started |

Everything in phases 0-2 only reads. The Create contracts page (steps 22-24) is the first screen that changes the exchange: it lists new contracts. It never overwrites an existing ticker, refuses the seed series `XLSX-STANDARD` and `XLSX-REGIONAL`, and records every batch in `admin.listing_runs` and the audit log.

Database migrations for the panel are `000030` to `000035` (`000035` adds `admin.listing_runs`).
