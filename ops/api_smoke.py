#!/usr/bin/env python3
"""End-to-end smoke test of the expansion endpoints as a throwaway demo user.

Usage: ops/api_smoke.py [--api https://api.sarvaex.com] [--ticker SX-FEDUB-26DEC-T4.00] [--user u_apitest]

Every resting order is placed far from the market and cancelled. One 1-lot round trip
(buy at the ask, close the position) exercises fills, fees and close-position. Costs well
under 1 USDC. Exits non-zero if any check fails.
"""
import argparse, json, sys, time, urllib.request, urllib.error

p = argparse.ArgumentParser()
p.add_argument("--api", default="https://api.sarvaex.com")
p.add_argument("--ticker", default="SX-FEDUB-26DEC-T4.00")
p.add_argument("--user", default=None, help="default: a fresh u_apitest_<timestamp> each run")
p.add_argument("--with-phase-d", action="store_true", help="also test rate-limit headers, account limits, portfolio, notifications and RFQ listing")
p.add_argument("--with-triggers", action="store_true", help="also test futures trigger orders (needs a gateway with them)")
p.add_argument("--futures-ticker", default="SXF-FFUB-26DEC", help="liquid OPEN futures contract for --with-triggers")
args = p.parse_args()
RUN = str(int(time.time()))
fails = []
last_ms = 0
last_headers = {}


def call(method, path, body=None, token=None, key=None, apikey=None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = "Bearer " + token
    if key:
        headers["Idempotency-Key"] = key
    if apikey:
        headers["X-API-Key"] = apikey
    data = json.dumps(body).encode() if body is not None else None
    global last_ms, last_headers
    t0 = time.time()
    req = urllib.request.Request(args.api + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            code, text = r.status, r.read().decode()
            last_headers = {k.lower(): v for k, v in r.headers.items()}
    except urllib.error.HTTPError as e:
        code, text = e.code, e.read().decode()
        last_headers = {k.lower(): v for k, v in e.headers.items()}
    except (TimeoutError, urllib.error.URLError, OSError) as e:
        code, text = 0, json.dumps({"transport_error": f"{method} {path}: {e}"})
    last_ms = int((time.time() - t0) * 1000)
    try:
        js = json.loads(text)
    except Exception:
        js = {"raw": text[:200]}
    return code, js


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + f"[{last_ms:>5}ms] " + name + ((" :: " + str(detail)[:200]) if detail else ""))
    if not ok:
        fails.append(name)


def order(i, price, count=1, tif="GTC", action="BUY", side="YES", **extra):
    o = {"client_order_id": f"smoke-{RUN}-{i}", "ticker": args.ticker, "side": side, "action": action,
         "price_ticks": price, "count": count, "tif": tif, "post_only": tif == "GTC",
         "reduce_only": False, "stp": "TAKER_AT_CROSS"}
    o.update(extra)
    return o


import secrets
user = args.user or f"u_apitest_{RUN}"
code, js = call("POST", "/v1/auth/register", {"name": "API Smoke Test", "user_id": user,
                "email": f"{user}@example.com", "password": secrets.token_urlsafe(18)})
token = js.get("token")
check(f"register throwaway user {user}", code in (200, 201) and token, js)
if not token:
    sys.exit(1)
code, js = call("POST", "/v1/demo/deposits/credit", {"amount_usdc": 20, "note": "smoke"}, token, f"smoke-fund-{RUN}")
check("fund 20 USDC", code == 200, js)

def touch(tries=20):
    """Best bid/ask. The bots cancel and re-seed their books every round, so a side can be
    empty for a moment; retry until both are present."""
    bid = ask = None
    for _ in range(tries):
        _, book = call("GET", f"/v1/markets/{args.ticker}/orderbook?depth=3")
        ask = (book.get("asks") or [{}])[0].get("price_ticks")
        bid = (book.get("bids") or [{}])[0].get("price_ticks")
        if ask and bid:
            break
        time.sleep(1.5)
    return bid, ask


best_bid, best_ask = touch()
check("order book has both sides", bool(best_ask and best_bid), (best_bid, best_ask))
if not (best_ask and best_bid):
    sys.exit(1)

# --- resting order, amend, cancel
far = 2
code, js = call("POST", "/v1/orders", order(1, far), token, f"smoke-o1-{RUN}")
o1 = (js.get("order") or js).get("order_id")
check("place resting order", code == 200 and o1 and not js.get("reject_code"), js)
code, js = call("POST", f"/v1/orders/{o1}/amend", {"price_ticks": far + 1}, token, f"smoke-a1-{RUN}")
check("amend order", code == 200 and js.get("amended_via") in ("IN_PLACE", "CANCEL_REPLACE"), js)
o1b = (js.get("order") or {}).get("order_id") or o1

# --- batch with one invalid order
batch = {"orders": [order(2, far), order(3, far), order(4, 0)]}
code, js = call("POST", "/v1/orders/batch", batch, token, f"smoke-b-{RUN}")
check("batch of 3 (one invalid)", code == 200 and js.get("accepted") == 2 and js.get("failed") == 1, js)
ids = []
for r in js.get("results", []):
    b = r.get("body") or {}
    oid = (b.get("order") or b).get("order_id")
    if r.get("status") == 200 and oid and not b.get("reject_code"):
        ids.append(oid)

# --- cancel-batch one, cancel-all the rest
if ids:
    code, js = call("POST", "/v1/orders/cancel-batch", {"order_ids": ids[:1]}, token, f"smoke-cb-{RUN}")
    check("cancel-batch", code == 200 and len(js.get("cancelled", [])) == 1, js)
code, js = call("POST", "/v1/orders/cancel-all", {"ticker": args.ticker}, token, f"smoke-ca-{RUN}")
check("cancel-all", code == 200 and not js.get("failed"), js)

# --- dead man's switch
code, js = call("POST", "/v1/account/cancel-after", {"seconds": 300}, token, f"smoke-d1-{RUN}")
check("cancel-after arm", code == 200, js)
code, js = call("GET", "/v1/account/cancel-after", token=token)
check("cancel-after state armed", code == 200 and js.get("armed") is True, js)
code, js = call("POST", "/v1/account/cancel-after", {"seconds": 0}, token, f"smoke-d0-{RUN}")
code, js = call("GET", "/v1/account/cancel-after", token=token)
check("cancel-after disarm", code == 200 and js.get("armed") is False, js)

# --- 1-lot round trip: buy at the ask, then close the position
best_bid, best_ask = touch()
code, js = call("POST", "/v1/orders", order(5, best_ask or 99, tif="IOC"), token, f"smoke-o5-{RUN}")
check("IOC buy fills", code == 200 and (js.get("fills") or js.get("order", {}).get("filled_count")), js)
code, js = call("POST", f"/v1/positions/{args.ticker}/close", {}, token, f"smoke-cl-{RUN}")
check("close position", code == 200 and js.get("position_before") is not None, js)
code, js = call("POST", f"/v1/positions/{args.ticker}/close", {}, token, f"smoke-cl2-{RUN}")
check("close when flat -> NO_POSITION", code == 400 and "NO_POSITION" in json.dumps(js), js)

# --- account reads
for name, path in [("account fees", "/v1/account/fees"), ("activity feed", "/v1/account/activity?limit=5"),
                   ("settlements", "/v1/account/settlements"), ("incentives", "/v1/account/incentives"),
                   ("fills", "/v1/account/fills?limit=5")]:
    code, js = call("GET", path, token=token)
    check(name, code == 200, js if code != 200 else "")

# --- public market data must stay anonymous (no user ids, order ids, hold ids or fees)
code, js = call("GET", f"/v1/markets/{args.ticker}/fills?limit=20")
leaks = [k for k in ("_user_id", "_order_id", "_hold_id", "_fee_") if k in json.dumps(js)]
check("public fills are anonymous", code == 200 and not leaks, leaks or (code, js))

# --- resolution of an open event is PENDING (not a 5xx); an unknown event is 404
_, mk = call("GET", "/v1/markets?state=OPEN&limit=1")
ev = ((mk.get("markets") or mk.get("contracts") or [{}])[0] or {}).get("event_ticker")
if ev:
    code, js = call("GET", f"/v1/events/{ev}/resolution")
    check("open event resolution -> 200 PENDING", code == 200 and js.get("status") in ("PENDING", "PROPOSED", "FINALIZED"), (code, js))
code, js = call("GET", "/v1/events/NO-SUCH-EVENT/resolution")
check("unknown event resolution -> 404", code == 404, (code, js))

# --- API key with limits: gateway refuses the second order
code, js = call("POST", "/v1/account/api-keys",
                {"name": f"smoke-{RUN}", "scopes": ["markets:read", "account:read", "orders:read", "trading:write"],
                 "limits": {"max_order_count": 1}}, token, f"smoke-k-{RUN}")
key, key_id = js.get("key"), js.get("key_id") or (js.get("api_key") or {}).get("key_id")
check("create key with limits", code in (200, 201) and key, js)
if key:
    code, js = call("POST", "/v1/orders", order(6, far, count=1), None, f"smoke-k1-{RUN}", apikey=key)
    check("key: order within limit", code == 200 and not js.get("reject_code"), js)
    code, js = call("POST", "/v1/orders", order(7, far, count=2), None, f"smoke-k2-{RUN}", apikey=key)
    check("key: order over max_order_count -> 403", code == 403 and "KEY_LIMIT_EXCEEDED" in json.dumps(js), (code, js))
    call("POST", "/v1/orders/cancel-all", {"ticker": args.ticker}, token, f"smoke-ca2-{RUN}")
    if key_id:
        code, js = call("DELETE", f"/v1/account/api-keys/{key_id}", token=token)
        check("revoke key", code in (200, 204), js)

def phase_d_checks():
    """Rate-limit headers, tighten-only account limits, portfolio, notifications, RFQ listing."""
    def new_user(tag):
        u = f"u_apitest_{tag}_{RUN}"
        _, js = call("POST", "/v1/auth/register", {"name": "API Smoke Test", "user_id": u,
                     "email": f"{u}@example.com", "password": secrets.token_urlsafe(18)})
        tok = js.get("token")
        call("POST", "/v1/demo/deposits/credit", {"amount_usdc": 100, "note": "smoke"}, tok, f"smoke-fund-{tag}-{RUN}")
        return tok

    ta, tb = new_user("da"), new_user("db")
    check("two Phase D users registered", bool(ta and tb))

    # --- X-RateLimit headers on a read and on a write
    code, js = call("GET", "/v1/account/balance", token=ta)
    h = last_headers
    check("read carries X-RateLimit-* headers", code == 200 and h.get("x-ratelimit-bucket") == "read"
          and int(h.get("x-ratelimit-limit", 0)) > 0 and 0 <= int(h.get("x-ratelimit-remaining", -1)) <= int(h.get("x-ratelimit-limit", 0))
          and 0 < int(h.get("x-ratelimit-reset", 0)) <= 60, {k: v for k, v in h.items() if k.startswith("x-ratelimit")})
    code, js = call("POST", "/v1/account/cancel-after", {"seconds": 0}, ta, f"smoke-rl-{RUN}")
    check("write is counted in its own bucket", code == 200 and last_headers.get("x-ratelimit-bucket") == "write", {k: v for k, v in last_headers.items() if k.startswith("x-ratelimit")})

    # --- account limits: read, tighten, refuse to raise
    code, lim = call("GET", "/v1/account/limits", token=ta)
    cur = lim.get("max_order_size_micro_usdc", 0)
    check("GET /v1/account/limits", code == 200 and cur > 0 and "daily_loss_limit_micro_usdc" in lim, (code, lim))
    new = cur // 2
    code, js = call("PUT", "/v1/account/limits", {"max_order_size_micro_usdc": new}, ta, f"smoke-lim1-{RUN}")
    check("lower max order size", code == 200 and js.get("limits", {}).get("max_order_size_micro_usdc") == new
          and js.get("changed", [{}])[0].get("field") == "max_order_size_micro_usdc", (code, js))
    code, js = call("PUT", "/v1/account/limits", {"max_order_size_micro_usdc": cur}, ta, f"smoke-lim2-{RUN}")
    check("raising a limit is refused -> LIMIT_CANNOT_BE_RAISED", code == 400 and js.get("error", {}).get("code") == "LIMIT_CANNOT_BE_RAISED"
          and js["error"].get("current") == new, (code, js))
    code, lim2 = call("GET", "/v1/account/limits", token=ta)
    check("a refused raise changed nothing", lim2.get("max_order_size_micro_usdc") == new, lim2)
    code, js = call("PUT", "/v1/account/limits", {"max_order_size_micro_usdc": new}, ta, f"smoke-lim3-{RUN}")
    check("asking for the current value is a no-op", code == 200 and js.get("changed") == [], (code, js))
    code, js = call("PUT", "/v1/account/limits", {}, ta, f"smoke-lim4-{RUN}")
    check("an empty limits request -> 400", code == 400, (code, js))
    code, js = call("PUT", "/v1/account/limits", {"per_contract_position_limit": {args.ticker: 10_000_000}}, ta, f"smoke-lim5-{RUN}")
    check("per-contract limit above the contract's own is refused", code == 400 and js.get("error", {}).get("code") == "LIMIT_CANNOT_BE_RAISED", (code, js))
    code, js = call("PUT", "/v1/account/limits", {"per_contract_position_limit": {args.ticker: 5}}, ta, f"smoke-lim6-{RUN}")
    check("lower a per-contract limit", code == 200 and js.get("limits", {}).get("per_contract_position_limit", {}).get(args.ticker) == 5, (code, js))
    code, js = call("PUT", "/v1/account/limits", {"per_contract_position_limit": {args.ticker: 6}}, ta, f"smoke-lim7-{RUN}")
    check("then raising it back is refused", code == 400, (code, js))
    code, js = call("PUT", "/v1/account/limits", {"max_order_size_micro_usdc": new - 1}, tb, f"smoke-lim8-{RUN}")
    check("another account's limits are independent", code == 200 and js["limits"]["max_order_size_micro_usdc"] == new - 1, (code, js))

    # --- portfolio
    code, pf = call("GET", "/v1/account/portfolio", token=ta)
    check("GET /v1/account/portfolio", code == 200 and {"as_of", "account", "positions", "margin", "working"} <= set(pf)
          and "equity_micro_usdc" in pf.get("account", {}) and pf["working"].get("pending_triggers") == 0, (code, list(pf)[:8]))
    code, risk = call("GET", "/v1/account/risk", token=ta)
    check("portfolio account block equals /v1/account/risk", code == 200 and pf.get("account", {}).get("equity_micro_usdc") == risk.get("equity_micro_usdc")
          and pf["account"].get("limits") == risk.get("limits"), (pf.get("account", {}).get("equity_micro_usdc"), risk.get("equity_micro_usdc")))

    # --- notifications: the limit change and a new API key each leave one
    code, js = call("POST", "/v1/account/api-keys", {"name": f"smoke-n-{RUN}", "scopes": ["markets:read"]}, ta)
    key_id = js.get("key_id")
    code, ns = call("GET", "/v1/account/notifications", token=ta)
    kinds = [n.get("kind") for n in ns.get("notifications", [])]
    check("notifications list shows LIMITS_TIGHTENED and API_KEY_CREATED, newest first",
          code == 200 and "LIMITS_TIGHTENED" in kinds and "API_KEY_CREATED" in kinds and kinds.index("API_KEY_CREATED") < kinds.index("LIMITS_TIGHTENED")
          and ns.get("unread_count", 0) >= 2, (code, kinds, ns.get("unread_count")))
    code, other = call("GET", "/v1/account/notifications", token=tb)
    check("another user's notifications are separate", code == 200 and "API_KEY_CREATED" not in [n.get("kind") for n in other.get("notifications", [])], (code, other.get("count")))
    code, only_unread = call("GET", "/v1/account/notifications?unread=true&limit=1", token=ta)
    check("unread filter and page size", code == 200 and only_unread.get("count") == 1 and only_unread.get("next_before"), (code, only_unread.get("count"), only_unread.get("next_before")))
    first_id = ns["notifications"][0]["notification_id"]
    code, js = call("POST", "/v1/account/notifications/read", {"ids": [first_id]}, ta)
    check("mark one read", code == 200 and js.get("marked") == 1 and js.get("unread_count") == ns["unread_count"] - 1, (code, js))
    code, js = call("POST", "/v1/account/notifications/read", {"ids": [first_id]}, ta)
    check("marking again changes nothing", code == 200 and js.get("marked") == 0, (code, js))
    code, js = call("POST", "/v1/account/notifications/read", {}, ta)
    check("mark-read with neither ids nor all -> 400", code == 400, (code, js))
    code, js = call("POST", "/v1/account/notifications/read", {"all": True}, ta)
    check("mark all read", code == 200 and js.get("unread_count") == 0, (code, js))
    if key_id:
        call("DELETE", f"/v1/account/api-keys/{key_id}", token=ta)
        code, ns = call("GET", "/v1/account/notifications?unread=true", token=ta)
        check("revoking a key leaves a new unread API_KEY_REVOKED", code == 200 and [n["kind"] for n in ns["notifications"]] == ["API_KEY_REVOKED"], (code, [n.get("kind") for n in ns.get("notifications", [])]))

    # --- RFQ listing: mine only
    expires = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 600))
    code, js = call("POST", "/v1/rfqs", {"client_rfq_id": f"smoke-rfq-{RUN}", "ticker": args.ticker, "side": "YES", "action": "BUY",
                    "requested_count": 1, "expires_at": expires}, ta, f"smoke-rfq-{RUN}")
    rfq = js.get("rfq") or js
    rid = rfq.get("rfq_id", "")
    check("create an RFQ", code == 200 and rid, (code, js))
    if rid:
        code, js = call("GET", "/v1/rfqs", token=ta)
        check("my RFQs list includes it", code == 200 and any(r.get("rfq_id") == rid for r in js.get("rfqs", [])), (code, js))
        code, js = call("GET", "/v1/rfqs?status=OPEN&role=creator", token=ta)
        check("status and role filters", code == 200 and any(r.get("rfq_id") == rid for r in js.get("rfqs", [])), (code, js))
        code, js = call("GET", "/v1/rfqs?status=CANCELLED", token=ta)
        check("a status it does not have excludes it", code == 200 and not any(r.get("rfq_id") == rid for r in js.get("rfqs", [])), (code, js))
        code, js = call("GET", "/v1/rfqs?role=any", token=tb)
        check("another user does not see my RFQ (no public feed)", code == 200 and not any(r.get("rfq_id") == rid for r in js.get("rfqs", [])), (code, js))
        code, js = call("GET", "/v1/rfqs?role=nobody", token=ta)
        check("an unknown role -> 400", code == 400, (code, js))
        code, js = call("GET", "/v1/rfqs?status=SIDEWAYS", token=ta)
        check("an unknown status -> 400", code == 400, (code, js))
        call("POST", f"/v1/rfqs/{rid}/cancel", {}, ta, f"smoke-rfq-c-{RUN}")
        code, js = call("GET", "/v1/rfqs?status=CANCELLED", token=ta)
        check("after cancelling it lists as CANCELLED", code == 200 and any(r.get("rfq_id") == rid for r in js.get("rfqs", [])), (code, js))


def trigger_checks():
    """Futures trigger orders, end to end: validation, list/get/cancel, then a real fire.

    Two throwaway users: A holds a long and a stop below the market; B sells into the bid so the
    last trade price crosses A's stop. A's stop must fire into a real market order that closes A.
    """
    ft = args.futures_ticker

    def new_user(tag):
        u = f"u_apitest_{tag}_{RUN}"
        _, js = call("POST", "/v1/auth/register", {"name": "API Smoke Test", "user_id": u,
                     "email": f"{u}@example.com", "password": secrets.token_urlsafe(18)})
        tok = js.get("token")
        call("POST", "/v1/demo/deposits/credit", {"amount_usdc": 2000, "note": "smoke"}, tok, f"smoke-fund-{tag}-{RUN}")
        return tok

    ta, tb = new_user("ta"), new_user("tb")
    check("two futures traders registered", bool(ta and tb))
    code, c = call("GET", f"/v1/markets/{ft}")
    tick = c.get("tick_size") or 1
    lo, hi = c.get("min_price_ticks"), c.get("max_price_ticks")
    check(f"{ft} is an OPEN futures contract", code == 200 and c.get("kind") == 2 and c.get("state") == 3, (code, c.get("kind"), c.get("state")))

    def futures_touch(tries=20):
        bid = ask = None
        for _ in range(tries):
            _, book = call("GET", f"/v1/markets/{ft}/orderbook?depth=3")
            ask = (book.get("asks") or [{}])[0].get("price_ticks")
            bid = (book.get("bids") or [{}])[0].get("price_ticks")
            if ask and bid:
                break
            time.sleep(1.5)
        return bid, ask

    def trig(i, typ, side, action, trigger, price=None, tok=None, **extra):
        o = {"client_order_id": f"smoke-trg-{RUN}-{i}", "ticker": ft, "side": side, "action": action,
             "order_type": typ, "trigger_price_ticks": trigger, "count": 1}
        if price is not None:
            o["price_ticks"] = price
        o.update(extra)
        return call("POST", "/v1/orders", o, tok or ta, f"smoke-trg-{RUN}-{i}")

    bid, ask = futures_touch()
    check("futures book has both sides", bool(bid and ask), (bid, ask))
    if not (bid and ask):
        return
    mid = (bid + ask) // 2
    far_low = max(lo or 1, mid - 40 * tick)

    # Binary contracts refuse triggers.
    code, js = call("POST", "/v1/orders", {"client_order_id": f"smoke-trg-bin-{RUN}", "ticker": args.ticker, "side": "YES",
                    "action": "SELL", "order_type": "STOP_MARKET", "trigger_price_ticks": 10, "count": 1}, ta, f"smoke-trg-bin-{RUN}")
    check("trigger on a binary contract -> TRIGGER_NOT_SUPPORTED", code == 400 and "TRIGGER_NOT_SUPPORTED" in json.dumps(js), (code, js))

    # Validation: missing trigger price, a stop-limit with no limit price, a trigger already reached.
    code, js = call("POST", "/v1/orders", {"client_order_id": f"smoke-trg-v1-{RUN}", "ticker": ft, "side": "LONG", "action": "SELL",
                    "order_type": "STOP_MARKET", "count": 1}, ta, f"smoke-trg-v1-{RUN}")
    check("trigger without trigger_price_ticks -> 400", code == 400, (code, js))
    code, js = trig("v2", "STOP_LIMIT", "LONG", "SELL", far_low)
    check("stop-limit without price_ticks -> 400", code == 400, (code, js))
    code, js = trig("v3", "STOP_MARKET", "LONG", "SELL", hi)
    check("stop already crossed (sell stop above the market) -> TRIGGER_ALREADY_CROSSED", code == 400 and "TRIGGER_ALREADY_CROSSED" in json.dumps(js), (code, js))

    # A pending stop: shape, get, list, cancel, cancel again.
    code, js = trig("p1", "STOP_MARKET", "LONG", "SELL", far_low)
    o = js.get("order") or {}
    tid = o.get("order_id", "")
    check("place STOP_MARKET -> TRIGGER_PENDING", code == 200 and tid.startswith("trg_") and o.get("status") == "TRIGGER_PENDING"
          and o.get("trigger_direction") == "LTE" and o.get("reduce_only") is True, js)
    code, js = call("GET", f"/v1/orders/{tid}", token=ta)
    check("get trigger by id", code == 200 and js.get("order_id") == tid, (code, js))
    code, js = call("GET", "/v1/orders?status=TRIGGER_PENDING", token=ta)
    check("list TRIGGER_PENDING includes it", code == 200 and any(x.get("order_id") == tid for x in js.get("orders", [])), (code, js))
    code, js = call("POST", f"/v1/orders/{tid}/cancel", {}, ta, f"smoke-trg-c1-{RUN}")
    check("cancel trigger", code == 200 and (js.get("order") or {}).get("status") == "TRIGGER_CANCELLED", (code, js))
    code, js = call("POST", f"/v1/orders/{tid}/cancel", {}, ta, f"smoke-trg-c2-{RUN}")
    check("cancel again -> ORDER_TERMINAL", code == 400 and js.get("reject_code") == "ORDER_TERMINAL", (code, js))
    # Another user cannot see or cancel it.
    code, js = call("GET", f"/v1/orders/{tid}", token=tb)
    check("another user cannot read it -> 404", code == 404, (code, js))
    # cancel-all sweeps pending triggers too.
    code, js = trig("p2", "TAKE_PROFIT", "LONG", "SELL", min(hi, mid + 40 * tick))
    tid2 = (js.get("order") or {}).get("order_id", "")
    check("place TAKE_PROFIT -> GTE", code == 200 and (js.get("order") or {}).get("trigger_direction") == "GTE", (code, js))
    code, js = call("POST", "/v1/orders/cancel-all", {"ticker": ft}, ta, f"smoke-trg-ca-{RUN}")
    check("cancel-all cancels pending triggers", code == 200 and tid2 in js.get("cancelled", []), (code, js))

    # The real thing. A goes long 1, parks a stop between the bid and the ask, B sells into the bid.
    bid, ask = futures_touch()
    if not (bid and ask and ask - bid >= 2 * tick):
        print("SKIP  fire test: the futures spread is under two ticks, so no trigger price fits between bid and ask")
        return
    code, js = call("POST", "/v1/orders", {"client_order_id": f"smoke-trg-open-{RUN}", "ticker": ft, "side": "LONG", "action": "BUY",
                    "order_type": "LIMIT", "price_ticks": ask, "count": 1, "tif": "IOC"}, ta, f"smoke-trg-open-{RUN}")
    opened = bool(js.get("fills"))
    check("A opens a 1-lot long", code == 200 and opened, (code, js))
    if not opened:
        return
    bid, ask = futures_touch()
    trigger = (bid + ask) // 2 if bid and ask else mid
    code, js = trig("fire", "STOP_MARKET", "LONG", "SELL", trigger)
    fid = (js.get("order") or {}).get("order_id", "")
    check(f"A places a stop at {trigger} (bid {bid} / ask {ask})", code == 200 and fid.startswith("trg_"), (code, js))
    # B sells into the bid: the trade prints at the bid, at or below A's stop.
    bid, ask = futures_touch()
    code, js = call("POST", "/v1/orders", {"client_order_id": f"smoke-trg-move-{RUN}", "ticker": ft, "side": "SHORT", "action": "BUY",
                    "order_type": "LIMIT", "price_ticks": bid, "count": 1, "tif": "IOC"}, tb, f"smoke-trg-move-{RUN}")
    check("B trades at the bid to move the price", code == 200 and bool(js.get("fills")), (code, js))
    state = {}
    for _ in range(40):
        _, state = call("GET", f"/v1/orders/{fid}", token=ta)
        if state.get("status") in ("TRIGGER_FIRED", "TRIGGER_REJECTED"):
            break
        time.sleep(0.5)
    check("the stop FIRED", state.get("status") == "TRIGGER_FIRED" and bool(state.get("fired_order_id")), state)
    if state.get("fired_order_id"):
        _, fired = call("GET", f"/v1/orders/{state['fired_order_id']}", token=ta)
        check("the fired order filled and closed the position", fired.get("status") in ("FILLED", "PARTIAL") and fired.get("reduce_only") is True, fired)
    # Tidy up: close whatever is left on both accounts.
    for tok, tag in ((ta, "a"), (tb, "b")):
        call("POST", f"/v1/positions/{ft}/close", {}, tok, f"smoke-trg-tidy-{tag}-{RUN}")
        call("POST", "/v1/orders/cancel-all", {"ticker": ft}, tok, f"smoke-trg-tidyc-{tag}-{RUN}")


if args.with_phase_d:
    phase_d_checks()

if args.with_triggers:
    trigger_checks()

print("\nRESULT:", "ALL PASSED" if not fails else "FAILED: " + ", ".join(fails))
sys.exit(1 if fails else 0)
