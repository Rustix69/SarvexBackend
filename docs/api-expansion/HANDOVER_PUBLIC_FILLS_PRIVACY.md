# Handover: public trade history exposed user and order ids (fixed 27 Nov 2026)

**Severity: high (privacy).** `GET /v1/markets/{ticker}/fills` is public (no login) and is
documented as "public anonymised trade history". It returned, for every trade, the **user id**
of both parties, both **order ids**, and each party's **fee**. This change makes it return
anonymised trades only.

## 1. The problem

### What was reported

An automated review flagged: *"Documented as 'Public anonymized trade history', yet exposes
internal `maker_order_id` values. Meanwhile `/trades` omits order IDs."*

### What is actually exposed (worse than reported)

The handler serialised the full internal fill record. One public response contained:

| Field | What it reveals |
|---|---|
| `maker_user_id`, `taker_user_id` | **Which account** made each trade. User ids are the usernames people chose at registration (3–32 characters), and they are also the login name |
| `maker_order_id`, `taker_order_id` | Which order each trade came from, so trades can be grouped into orders and orders into strategies |
| `maker_fee_micro_usdc`, `taker_fee_micro_usdc` | What each party paid |
| (`API.md` also documented `maker_hold_id`, `taker_hold_id`; the code did not return those) | |

### Why it matters

- **Anyone can rebuild a user's trading history and positions** without logging in, by paging
  through every market's fills and grouping by user id. That covers trader activity, strategy,
  P&L direction, and the bot accounts' behaviour (`u_bot_001`…`050`).
- **It publishes login names.** Because `user_id` is the login identifier, the endpoint handed
  out a list of every active trader's username, which is half of what a password-guessing
  attack needs.
- **It contradicts the documentation and the other feeds.** `/v1/markets/{ticker}/trades` and the
  `market_trade` WebSocket frame were already anonymous; only this route leaked.

### Root cause

`list_market_fills` (public) and the internal fill representation shared one serialiser,
`fill_record_core_json`, which was written for internal use and included every column. The
private route (`/v1/account/fills`) uses its own serialiser and was always correct.

## 2. The fix

### Gateway (`services/gw-rest/src/main.rs`)

- Replaced `fill_record_json` / `fill_record_core_json` with **`public_fill_json`**, used only by
  the public route. It returns:

  ```json
  {
    "fill_id": "fill-123", "ticker": "SX-…", "global_seq": 8201, "contract_seq": 421,
    "maker_side": "YES", "maker_action": "BUY", "taker_side": "NO", "taker_action": "BUY",
    "price_ticks": 51, "yes_price_ticks": 51, "no_price_ticks": 49,
    "count": 10, "aggressor_side": "NO", "ts": "2026-09-25T09:10:00Z"
  }
  ```

- **Removed:** `maker_user_id`, `taker_user_id`, `maker_order_id`, `taker_order_id`,
  `maker_fee_micro_usdc`, `taker_fee_micro_usdc`.
- **Kept:** sides and actions of each party, price (YES-book and both outcome prices), size,
  aggressor and time. These describe the trade, not the traders. The website's trade tape reads
  `taker_action`, which is unchanged.
- The old serialisers are deleted, so nothing else can reuse them by accident.
- **New test `public_fills_are_anonymised`:** builds a fill with user, order and hold ids and
  fees, and fails if any of them, or any of those field names, appears in the public output.

### Unchanged

- `GET /v1/account/fills` (authenticated): still returns your own fills with `order_id`, `role`,
  and `fee_micro_usdc`.
- WebSocket `market_trade` (public): was already anonymous.
- WebSocket `private` / `orders` (authenticated): unchanged.
- `GET /v1/markets/{ticker}/trades`: already anonymous.

### Clients and docs

| File | Change |
|---|---|
| `API.md` | Response example without ids, hold ids and fees; a note that the route is anonymised and that the fields were removed on 27 Nov 2026 |
| `cli/sarvaex-cli/crates/sarvaex-sdk/src/models.rs` | `PublicFill` drops the two fee fields and says it is anonymised. The struct is `#[serde(default)]`, so older and newer gateways both deserialise |
| `cli/sarvaex-cli/scripts/gen_openapi.py`, `openapi.yaml` | `PublicFill` schema: fees removed, `yes_price_ticks` / `no_price_ticks` added, description added (regenerated) |
| `cli/sarvaex-cli/crates/sarvaex-mock-gateway/src/lib.rs` | The mock's public fills are anonymised the same way, so SDK tests cannot depend on the leaked fields |

## 3. Compatibility

- **SarvaEX website:** unaffected. It reads `taker_action` / `takerAction`, price, count and
  sequence from this route, never ids or fees.
- **SDK, CLI and MCP:** unaffected. `PublicFill` never had id fields; the fee fields were
  dropped, and old SDK versions simply see them as 0.
- **Third-party clients** that read `maker_order_id`, `taker_order_id`, `*_user_id` or
  `*_fee_micro_usdc` from this route will no longer get them. That is the intent. They should use
  `/v1/account/fills` for their own trades. This is a breaking change, so mention it in the
  changelog.

## 4. How it was tested

| Check | Result |
|---|---|
| `cargo test -p gw-rest` | 41 passed, including `public_fills_are_anonymised` |
| CLI/SDK workspace `cargo test`, clippy `-D warnings`, `cargo fmt --check` | all pass |
| Real `gw-rest` + `order-router` + Postgres 16 | Stored a fill whose parties were `alice_private` / `bob_private` with orders `ord_secret_*`, hold ids and a 25 500-micro fee, then queried `GET /v1/markets/{ticker}/fills` over HTTP. The response had price, size, sides, aggressor and time, and **none** of the user ids, order ids, hold ids or fee fields |
| `openapi.yaml` | Regenerated from `gen_openapi.py`; the diff is only the `PublicFill` schema |

## 5. Deploy

1. Roll `gw-rest`. There is no migration and no other service changes.
2. Check on production:
   ```bash
   curl -s https://api.sarvaex.com/v1/markets/<TICKER>/fills?limit=5 \
     | grep -E '_user_id|_order_id|_fee_' && echo "STILL LEAKING" || echo "ok"
   ```
3. Add that check to `ops/api_smoke.py` so a regression is caught.
4. Release the SDK/CLI with the model change (next minor version).
5. Changelog: *"`GET /v1/markets/{ticker}/fills` is now anonymised: user ids, order ids and fees
   are no longer returned. Use `GET /v1/account/fills` for your own fills."*

## 6. Follow-ups (decisions for the team)

1. **The data already exposed cannot be recalled.** Anyone who scraped the route before the fix
   has usernames and trade histories. Decide whether this needs a user notice, depending on how
   long the route has been live with real users and on legal advice about your obligations.
2. **Login names are public-facing identifiers.** Consider letting users log in with email, and
   rate-limit or lock out login attempts per username (`POST /v1/auth/login`) if that is not
   already in place, since the list of usernames was public.
3. **Audit the other public routes.** In this pass `/v1/markets/{t}/settlement`,
   `/v1/events/{e}/resolution`, `/v1/markets/{t}/stats`, `/candles`, `/trades`, `/orderbook` and
   `/v1/orderbooks` were checked and return no user or order ids. Keep a rule: **public
   serialisers are written field by field, never by reusing an internal record**, and every
   public route gets an "anonymised" test like the one added here.
4. **Planned public features must follow the same rule.** The holders panel and leaderboard
   (`REMAINING_FEATURES_PLAN.md`, §9) show only opted-in public aliases, never user ids.
