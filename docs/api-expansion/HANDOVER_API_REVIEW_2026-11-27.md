# Handover: API review findings, 27 Nov 2026

An external review of the public API raised four findings. This document covers each one: what
was wrong, what was changed, and what to check.

| # | Level | Finding | Outcome |
|---|---|---|---|
| 1 | BUG | Resolution endpoint returns 502 for open events | **Fixed** |
| 2 | WARN | Public fills expose order ids | **Fixed separately**: `HANDOVER_PUBLIC_FILLS_PRIVACY.md` (user ids were exposed too) |
| 3 | INFO | `kind` and `aggressor_side` formats differ between routes | `kind_name`/`state_name` added (non-breaking). **`aggressor_side` left as is** (changing it would break WebSocket clients; revisit with a v2) |
| 4 | INFO | Rate-limit headers exposed via CORS | Positive finding, **no action** |

---

## 1. Resolution endpoint returned 502 for unresolved events

### Problem

`GET /v1/events/{event_ticker}/resolution` on an event that has no resolution yet, which is
every open event, returned:

```
HTTP 502  {"error":{"code":"INTERNAL","message":"resolution not found"}}
```

The website's API docs show this case as `200 {"status":"PENDING","outcome":null}`. A 502 tells
clients "the server is broken, retry", so SDKs and bots retried a request that could never
succeed, and monitoring counted every look at an open event as a server error.

**Cause.**
- `oracle-svc`'s `load_resolution` turned "no row" into an internal error
  (`fetch_optional(...).context("resolution not found")`, then `map_err(internal)`).
- The gateway maps gRPC `Internal` to HTTP 502.
- Unknown events and unresolved events were indistinguishable.

### Fix

**`services/oracle-svc/src/main.rs`, `get_resolution`:** returns gRPC `NotFound` when the event
has no resolution row. Real errors stay `Internal`.

**`services/gw-rest/src/main.rs`, `get_resolution`:** on `NotFound` it asks `refdata-svc`
whether the event exists:

| Situation | Response |
|---|---|
| Event exists, nothing proposed yet | `200` `{event_ticker, status: "PENDING", outcome: null, numeric_value: null, categorical_value: null, attestations: [], proposed_at: null, finalized_at: null}` |
| Event does not exist | `404 NOT_FOUND "event not found"` |
| Resolution exists | `200` as before, plus `outcome` |
| Oracle or refdata really failing | `502` / `503` as before |

**New field `outcome`** on every resolution:
- When the status is `FINALIZED`, it is the final result: the categorical value if there is one,
  otherwise the numeric value.
- In any other status it is `null`.
- A proposed value is still visible in `numeric_value` / `categorical_value`, as before.

**Deploy-order safe.** The gateway also treats the old oracle's `Internal "resolution not found"`
as "missing" (`resolution_missing`), so the gateway can be rolled before or after the oracle.
That fallback can be removed once both are deployed.

---

## 2. Public fills exposed order ids (and user ids)

Fixed in the previous change; see `HANDOVER_PUBLIC_FILLS_PRIVACY.md`. The review only noticed
order ids, but user ids (which are login names) and per-party fees were also public. All three
are removed.

---

## 3. Inconsistent formats

### 3a. `kind` and `state`: names in filters, numbers in responses

`GET /v1/markets?kind=BINARY` takes names, but every contract in the response has
`"kind": 1, "state": 3`.

**Not changed:** the numbers stay. The website, the SDK's `Contract` model (`kind: i64`) and
any third-party client read them; turning them into strings would break all of those.

**Changed (additive):**
- Responses now carry **`kind_name`** (`BINARY`, `FUTURES`) and **`state_name`** (`OPEN`, `CLOSED`,
  …) next to the numbers.
- The `kind` and `state` filters accept **either form**: `kind=1` or `kind=BINARY`; `state=3` or
  `state=OPEN`.
- **Bug fixed along the way:** an unrecognised `state` (for example `state=3` before this change,
  or a typo such as `state=opn`) was silently ignored and returned **every** market in every
  state. It now returns `400 INVALID_ARGUMENT`. A client that relied on garbage being ignored will
  see an error. The website sends `state=OPEN`, which is unaffected.

### 3b. `aggressor_side`: number in `/trades` and on the WebSocket, name in `/fills`

**Not changed.** Making it a name on `/trades` and the WebSocket frames is a breaking change for
clients that compare it with a number, and it is only a consistency finding. Deferred to a v2.

### Recommendation for later

In a `v2` of the API, return every enum as a name (`kind`, `state`, order `side` / `action` /
`status`, …) and keep the numbers only in `v1`. Doing it inside `v1` would break clients; the
`*_name` fields are the bridge until then.

---

## 4. Rate-limit headers and CORS

The gateway sends `X-RateLimit-Limit`, `-Remaining`, `-Reset` and `-Bucket`, and exposes them to
browsers with `Access-Control-Expose-Headers: *`. That is correct; no action.

---

## Files changed

```
services/oracle-svc/src/main.rs           get_resolution: NotFound when there is no resolution row
services/gw-rest/src/main.rs              PENDING / 404 for resolutions, `outcome`, kind_name/state_name,
                                          numeric filters, invalid state = 400, tests
API.md                                    resolution states, filters and names
docs/api-expansion/HANDOVER_API_REVIEW_2026-11-27.md   this file
```

## Tests

| Check | Result |
|---|---|
| `cargo test -p gw-rest` | 44 passed, incl. `pending_resolution_has_the_documented_shape`, `outcome_is_set_only_when_finalized`, `market_filters_accept_names_and_numbers` |
| `oracle-svc` | builds; behaviour checked live (below) |
| **Live: real `gw-rest` + `refdata-svc` + `oracle-svc` on Postgres 16** | unresolved event → `200 PENDING, outcome null`; finalized event → `200 FINALIZED, outcome "YES"`; unknown event → `404 NOT_FOUND`; `?state=3&kind=2` and `?state=OPEN&kind=FUTURES` return the same contract with `kind_name: FUTURES, state_name: OPEN`; `?state=opn` → `400` |

## Deploy

1. Roll `oracle-svc` and `gw-rest`, in any order (the gateway handles both oracle
   versions). No migration.
2. Check:
   ```bash
   curl -s -w ' %{http_code}\n' https://api.sarvaex.com/v1/events/<OPEN_EVENT>/resolution   # 200 PENDING
   curl -s -w ' %{http_code}\n' https://api.sarvaex.com/v1/events/NOPE/resolution           # 404
   curl -s 'https://api.sarvaex.com/v1/markets?state=3&limit=1' | grep -o '"state_name":"[A-Z]*"'
   ```
3. Changelog entries:
   - Resolution: `200 PENDING` for open events, `404` for unknown events, new `outcome` field.
   - Markets: `kind_name` / `state_name`; filters accept numbers; invalid `state` is `400`.
4. Add the two resolution checks to `ops/api_smoke.py`.
