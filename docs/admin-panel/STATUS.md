# Admin panel: status

Plan: `ADMIN_PANEL_PLAN.md` (66 steps, 10 phases). Updated 17 Nov 2026.

**Summary:** 4 of 66 steps done, 3 partly done (about 7-8%). Everything so far is read-only: the panel
shows numbers but has no write actions yet.

Live on prod: `admin-svc` behind `https://api.sarvaex.com/admin/v1/`, the page at `https://sarvaex.com/admin`,
migration `000030_admin_panel`, one OWNER (`admin`).

## Done

| Step | What exists |
|---|---|
| 1. Database schema | Migration 30 applied: operators, append-only audit log, settings, plus time indexes on fills and users. |
| 2. `admin-svc` service | Runs on the box with its own signing secret (`ADMIN_JWT_SECRET`, different from the trader secret). |
| 3. Operator login | Single OWNER. Lockout (5 wrong passwords, 15 minutes), per-IP rate limit, session cut-off when an account is disabled, password change. OPERATOR and ANALYST are in the schema but unused. |
| 4. Audit writer | Logins, failed logins and password changes are recorded. The log rejects updates, deletes and truncates. |

## Partly done

| Step | Done | Missing |
|---|---|---|
| 5. Frontend shell | `/admin` sign-in, dashboard, change-password dialog, platform look | Navigation, side menu, role-aware screens |
| 13. Command center | 8 summary tiles and a "needs attention" list | Charts, drill-downs, trends |
| 21. Audit viewer | Audit API endpoint (`GET /admin/v1/audit`) | A screen for it, global search |

## Not started

| Phase | Steps | What it gives you |
|---|---|---|
| 1. Start tracking | 6-12 | Login events, usage, location, order book snapshots (data for later phases) |
| 2. See everything, read-only | 14-20 | System health, contracts, users, orders, ledger, settlement records, analytics |
| 3. Contracts on autopilot | 22-28 | Create contracts by form or workbook, rolling templates, market requests, lifecycle controls |
| 4. Act on users and the exchange | 29-34 | Suspend users, risk limits, exchange mode, credit funds (OWNER only), API keys, announcements |
| 5. Resolution and settlement | 35-40 | Settlement queue and preview, two-person approval, public notices, disputes |
| 6. Money integrity and risk | 41-44 | Automated checks, exposure views, stress test |
| 7. Alerts and reports | 45-47 | Alert rules, delivery, scheduled reports |
| 8. Surveillance and compliance | 48-54 | Book replay, detectors, cases, KYC, retention exports |
| 9. Growth and market quality | 55-61 | Market makers, liquidity, fee tiers, promo credits |
| 10. Usability and security | 62-66 | Saved views, view-as-user, flags, incident log, 2FA and IP allow-list |

## Before any write power

- Step 66 (2FA and an IP allow-list): the panel is public and the first password is weak.
- A second OWNER: two-person settlement approval needs two.
- Later migrations start at **000031** (30 is taken).

## Rollout scripts

- `ops/deploy_admin_svc.sh`: first-time service rollout on the box (prompts for the first owner's password, removes it afterwards).
- `ops/add_admin_nginx.sh`: adds the `/admin/v1/` proxy to nginx (backup, test, restore on failure).
