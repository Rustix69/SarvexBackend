# Admin panel: contract listing automation, implementation plan

Dec 4, 2026 · @Tribhuvan bisen

## Summary

Listing a new month of an existing contract type should take three inputs: the series, the close date and the strikes. Today the Create contracts page needs about 20 typed fields, including four ticker/title fields and a ticker stem that duplicates the event ticker.

The plan has five phases. Phases 1–4 are almost entirely frontend work in `frontend/src/AdminApp.jsx` (`BLANK_FORM`, `buildBody`, `CreateContracts`), because the backend `services/admin-svc/src/builder.rs` already validates batches, supports above and below payoffs, and reuses existing events. Phase 5 is a data migration that gives every contract type its own standard series.

| Phase | What changes | Where | Size |
| --- | --- | --- | --- |
| 1. Ticker and title automation | Event ticker, stem and event title generated; series picked from a list | Frontend | S |
| 2. Strike ladder editor | Row editor, From/To/Step generator, row checks | Frontend | M |
| 3. Add strikes to a live event | Show existing strikes, lock inherited settings | Frontend + one endpoint field | S |
| 4. Copy from last event | Series defaults pre-fill the whole form | Frontend + one endpoint | M |
| 5. Standard series catalog | One series per contract type, migrate off `XLSX-STANDARD` | Seeds, migration, API docs | M |

Phases 1 and 2 ship together and remove most of the typing. Phase 5 can run in parallel because it touches different files.

## Naming model

The standard, permanent ticker for a contract type is the **series** ticker, not the event ticker. It works like an options chain: the series is the underlying (`NVDA`), each event is one expiry, each contract is one strike.

&#91;embedded content: series → event → contract, with the options-chain equivalent\]

Events must stay one per period: each event has its own resolution date and strike decimals, and settlement runs per event (`settlement-svc/src/event_settlement.rs`). The public API already filters by `series_ticker` and `event_ticker`.

| Level | Format | Example | Typed or generated |
| --- | --- | --- | --- |
| Series | Short code, A–Z 0–9 | `USCPIYOY` | Picked from list; new ones confirmed once |
| Event | `{SERIES}-{YYMON}` or `{SERIES}-{YYMONDD}` | `USCPIYOY-26DEC` | Generated from close date |
| Binary contract | `SX-{EVENT}-T{strike}` | `SX-USCPIYOY-26DEC-T1.5` | Generated |
| Future | `SXF-{EVENT}` | `SXF-USCPIYOY-26DEC` | Generated |

## Phase 1: Ticker and title automation

The operator picks a series and a close date; the event ticker, stem and event title fill themselves in.

| Field | Today | After |
| --- | --- | --- |
| Series ticker | Typed | Picked from list; for a new series, suggested from the title and confirmed |
| Series title | Typed | Typed once per new series |
| Event ticker | Typed | Generated: `{SERIES}-{period}` |
| Event title | Typed | Generated: `{series title} — {period words}`, editable |
| Ticker stem | Typed | Removed; equals the event ticker |

Tasks:

1. Add `periodCode(closeAtIso, granularity)`. Monthly gives `26DEC`, daily gives `26DEC15`, using the UTC date of the close time.
2. Add a **Period** select (Monthly / Daily) to section 2, default Monthly. Store it per series later in Phase 4.
3. Generate `eventTicker = series + '-' + periodCode`. Show it read-only with an **Edit** toggle for overrides.
4. If the generated ticker is already in `options.events`, append `-2`, `-3` and so on, and show "`USCPIYOY-26DEC` exists, using `USCPIYOY-26DEC-2`".
5. Generate the event title from the series title plus "December 2026" or "15 Dec 2026". Track a `titleEdited` flag so a manual edit is never overwritten.
6. Delete the **Ticker stem** input. In `buildBody`, set `stem = eventTicker`; contract tickers stay `SX-{stem}-T{k}` and `SXF-{stem}`. Remove the "Fill in the ticker stem" check.
7. For a new series, the code is generated from picked parts (see Phase 5, "Automatic series codes"); until that ships, suggest a code from the title: uppercase letters and digits of the main words, at most 12 characters. Must pass `ticker_ok` (3–64 chars, A–Z 0–9 . -). Warn if it exists or is in `reserved_series`.
8. When "Use an existing event" is picked, show the event's series ticker and title read-only.
9. Make the placeholders consistent: series `USCPIYOY`, event `USCPIYOY-26DEC`.

Note: the backend's `ticker_date` only reads full `YYMONDD` codes. Monthly tickers like `26DEC` are not date-checked, so the form must build them from the close date and never let them drift. Daily tickers are checked by the existing `TICKER_DATE_MISMATCH` warning.

## Phase 2: Strike ladder editor

The comma-separated **Strikes** box becomes a list of rows, one per contract, with a generator that fills them. The request shape sent to `/admin/v1/contracts` does not change.

Every market is one question with a ladder of strikes, each strike strictly above (or below) a number. The event title is the question, for example "What will US CPI YoY be for December 2026?". Each strike's contract question is generated from it: "Will US CPI YoY for December 2026 be above 1.5%?". Range ("between") contracts are out of scope.

Tasks:

1. Replace `strikes: ''` in `BLANK_FORM` with `strikes: [{ id, k: '' }]`.
2. Render one row per strike: value input, live ticker preview (`SX-USCPIYOY-26DEC-T1.5`), live question preview, remove button.
3. Add an **Add strike** button that appends an empty row.
4. Add a generator: **From**, **To**, **Step** and a **Generate** button that replaces the rows. Do the maths with BigInt on scaled integers (reuse `scaled()`), so 1.0 + 0.3 × 1 gives exactly `1.3`.
5. Work out **Strike decimals** from the most precise strike entered, and keep the select only as an override. Existing events lock it to their `outcome_divider`.
6. Check each row in the form: empty, duplicate, not a number, or more decimals than allowed. Show the message on the row and block **Check these contracts** until fixed.
7. Sort rows by numeric value before building the request, so tickers list in ladder order.
8. Cap a ladder at the backend's `MAX_BATCH` of 200 contracts and say so in the form.

## Phase 3: Add strikes to a live event

Picking "Use an existing event" should show what is already listed and let the operator add rows only.

Tasks:

1. Backend: extend `GET /admin/v1/listing/options` (`options()` in `builder.rs`) so each event also returns its contracts: `ticker`, `kind`, `payoff_rule`, `state`. Alternative: a new `GET /admin/v1/events/{ticker}/contracts`.
2. Show existing strikes as locked rows marked "listed", with their state.
3. Lock inherited settings: strike decimals from `outcome_divider`, stem from the event ticker, comparator from the existing contracts.
4. A new row that matches an existing strike is shown as "already listed, will be skipped", which matches how `build` skips existing tickers.
5. Copy close time, settlement source and limits from an existing contract in the event, editable.

## Phase 4: Copy from last event

When a series is picked, a **Copy from last event** button fills the form from that series' most recent event, so a new month needs only the close date and the centre strike.

What gets copied: question template, comparator and "or equal", strike decimals, strike step, settlement source, category, subcategory, region, priority, max order size, position limit, and for pairs the future's underlying, display units, US$ per unit and band width.

Tasks:

1. Backend: add `GET /admin/v1/series/{ticker}/last-event`. It returns the latest event in the series and one contract per kind with its terms and `meta`.
2. Rebuild the question template from the stored question by putting `{strike}` back where the strike value was. If that fails, leave the question empty for the operator.
3. Rebuild the strike step from the gaps between the copied strikes. Ask only for a new centre strike and the number of strikes each side.
4. Roll the close time forward by the series period (one month or one day) as a suggestion; the operator confirms it.
5. Suggest the future's price band as lowest strike minus one step to highest strike plus one step, so the backend's `BAND_DOES_NOT_CONTAIN_STRIKES` check passes.
6. Later option: store defaults on the series itself (new migration `000036`, a `defaults jsonb` column on `refdata.series`) so a template exists before the first event. Not needed for the first version.

## Phase 5: Standard series catalog

Every contract type gets one permanent series ticker, so `GET /v1/markets?series_ticker=USCPIYOY` returns all CPI contracts and nothing else. Today most of the catalog sits under two catch-all series, `XLSX-STANDARD` and `XLSX-REGIONAL`, so that query returns CPI, oil, BTC and Fed contracts mixed together.

The seed scripts re-run on every start (`services/migrations/run.sh`) and re-upsert contract terms. A one-off SQL migration alone would be undone at the next deploy, so the seed files must change too.

Tasks:

1. Agree the standard series list. Start from the codes already in contract tickers: `USCPIYOY`, `USCPIMOM`, `FEDUB`, `RBIDEC`, `ECBDEC`, `BOJDEC`, `INCPI`, `EZHICP`, `BTCD`, `WTI`, `BRENT`, `NIFTY`, `SPX`, `NDX`, `USDINR`, `HIGHNY` and so on. Merge near-duplicates (for example `FEDDEC` and `FEDUB` may both belong under `FEDRATE`).
2. Write `docs/series-catalog.md`: series ticker, title, category, period (monthly/daily), settlement source. This is the list API users learn.
3. Update `services/seeds/000001_refdata.sql` and `000004_contract_catalog.sql`: insert the new series, and point each seeded event and contract at its proper series.
4. Keep existing event tickers such as `XEV-STD-ECO-01` unchanged. Risk and settlement key on `event_ticker` (cross-margin, `event_settlement.rs`), so renaming live events is risky and gains little. New events use the Phase 1 naming.
5. Add migration `000036_standard_series.up.sql` (and `.down.sql`) that inserts the new series and updates `series_ticker` on existing events and contracts. Both columns reference `refdata.series`, so insert series first.
6. Leave `XLSX-STANDARD` and `XLSX-REGIONAL` in place but empty, and keep them in `RESERVED_SERIES` until nothing references them.
7. Update `API.md` examples and the CLI mock gateway (`cli/sarvaex-cli/crates/sarvaex-mock-gateway`) to use real series tickers.
8. In the admin form, make the series a pick-from-list field. New series are created only through the New contract type dialog, which generates the code automatically (see "Automatic series codes" below); it replaces the planned **New series** button (OWNER and OPERATOR roles), so nobody creates `CPI-US` next to `USCPIYOY` by accident.
9. Check the public site: `App.jsx` shows `series_ticker` as the market breadcrumb, so it will start showing `USCPIYOY` instead of `XLSX-STANDARD`. Add a series title lookup if a readable name is wanted there.

### Automatic series codes

A new series code is built by the system from a few picked parts, checked for duplicates, and locked once saved. Nobody types a code, so the same contract type always gets the same code.

| Region | Measure | Variant | Generated code | Generated title |
| --- | --- | --- | --- | --- |
| US | CPI | Year-on-year | `USCPIYOY` | US CPI, year-on-year |
| US | CPI | Month-on-month | `USCPIMOM` | US CPI, month-on-month |
| IN | CPI | Year-on-year | `INCPIYOY` | India CPI, year-on-year |
| (none) | BTC | Daily close | `BTCD` | Bitcoin, daily close |
| (none) | WTI | Price | `WTI` | WTI crude oil, price |

Rules:

- **Code = region code + measure code + variant code,** joined with no separators and checked with `ticker_ok`.
- **Same parts, same code.** If a series with those parts exists, the form says "This contract type already exists" and opens it instead of creating a duplicate.
- **Locked after creation.** The code and its parts cannot be edited once saved; only the title and description can.
- **New parts are added once.** An OWNER or OPERATOR adds a new region, measure or variant (name + short code) to the lists; after that, codes using it are automatic.
- **Region is optional.** Global markets (commodities, crypto, FX pairs) pick "No region" and the code is just measure + variant: `WTI`, `BRENT`, `GOLD`, `BTCD`. Store no region as an empty string, not NULL, so the unique index still blocks duplicates (Postgres treats NULLs as different). A commodity tied to a place keeps its region, for example US gasoline → `USGAS`.
- **Indices and currency pairs** have no region and usually no variant: their market name is already unique (`SPX`, `NDX`, `NIFTY`, `BANKNIFTY`, `USDINR`, `EURUSD`).
- **Company KPIs:** measure = the company's stock symbol, variant = the KPI, no region: Nvidia EPS → `NVDAEPS`, Nvidia revenue → `NVDAREV`. Each earnings release is one event, named by its release date (`NVDAEPS-27FEB25`), with the fiscal quarter in the event title.
- **Every part code is unique across all kinds,** so a stock symbol can never clash with a commodity or index code. Adding a part whose code already exists is refused.

Tasks:

1. Migration `000037_series_parts`: a table `refdata.series_parts (kind, code, name)` with kind = region, measure or variant, and columns `region_code`, `measure_code`, `variant_code` on `refdata.series` with a unique index on the three.
2. A database trigger that rejects any update to `series_ticker` or the three part columns after insert.
3. Seed the part lists from today's catalog (regions US, IN, EZ, JP, AE and so on; measures CPI, policy rate, BTC, WTI, NIFTY and so on).
4. Backend: `POST /admin/v1/series` takes the three parts, builds the code, returns `409` with the existing series if the parts are taken, and writes an audit entry. OWNER and OPERATOR only.
5. Backend: `GET/POST /admin/v1/series-parts` to list and add parts.
6. Frontend: a **New contract type** dialog with three dropdowns (plus "Add new…" in each), a live preview of the code and title, and the duplicate message.
7. Map today's codes to parts in the Phase 5 migration, so existing series also carry their parts.

## Backend and API changes

The backend needs two read endpoints and one data migration. Validation and listing logic in `build` stays as it is.

| Change | File | Phase |
| --- | --- | --- |
| Return each event's contracts from `/admin/v1/listing/options`, or add `GET /admin/v1/events/{ticker}/contracts` | `services/admin-svc/src/builder.rs`, `lib.rs` (route) | 3 |
| Add `GET /admin/v1/series/{ticker}/last-event` | `services/admin-svc/src/builder.rs`, `lib.rs` | 4 |
| Optional: a warning when a monthly event ticker's period doesn't match the close month | `builder.rs` (`ticker_date` or a sibling) | 1 |
| New standard series and re-pointed events/contracts | `services/seeds/*.sql`, migration `000036_standard_series` | 5 |
| Series catalog doc and updated examples | `docs/series-catalog.md`, `API.md`, CLI mock gateway | 5 |
| Automatic series codes: series\_parts table, lock trigger, POST /admin/v1/series, GET/POST /admin/v1/series-parts | Migration 000037\_series\_parts, services/admin-svc/src/ | 5 |

The public API already filters by series and event: `GET /v1/markets?series_ticker=…`, `GET /v1/markets?event_ticker=…` and `GET /v1/events?series_ticker=…`. No public API change is needed.

## Testing and rollout

1. Frontend unit tests (next to `futures.test.js`): `periodCode`, the taken-ticker suffix, the series code suggestion, and the ladder generator's decimal precision.
2. Backend: extend `services/admin-svc/tests/builder.rs` for the two new endpoints.
3. Migration: run `000036` up and down on a copy of staging data. Confirm positions, margin and settlement still find every contract, and that a restart (seeds re-run) keeps the new series.
4. Manual run-through on staging:
   1. New series and new monthly CPI event with 5 above-strikes.
   2. Next month under the same series using **Copy from last event**.
   3. One extra strike added to a live event.

   Each must pass **Check these contracts** with no ticker or band warnings.
5. Release order: Phases 1+2 together, then 3, then 4. Phase 5 ships separately, in a deploy where seeds and migration land together.

## Open decisions

Decided:

- **Contract shape:** every market is one question with above or below strikes. No range ("between") contracts.
- **Event ticker prefix:** none, plain `USCPIYOY-26DEC`, like Kalshi's `KXCPI-26DEC`.
- **Existing events:** `XEV-STD-*` tickers stay as they are; only new events use the new naming.
- **Series list rule:** different question styles get separate series, for example `USCPIYOY` apart from `USCPIMOM`, and a Fed decision market apart from a Fed rate-level ladder. The final list of codes goes in `docs/series-catalog.md` (Phase 5).
- **Who can create a series:** OWNER and OPERATOR.
