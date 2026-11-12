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
args = p.parse_args()
RUN = str(int(time.time()))
fails = []
last_ms = 0


def call(method, path, body=None, token=None, key=None, apikey=None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = "Bearer " + token
    if key:
        headers["Idempotency-Key"] = key
    if apikey:
        headers["X-API-Key"] = apikey
    data = json.dumps(body).encode() if body is not None else None
    global last_ms
    t0 = time.time()
    req = urllib.request.Request(args.api + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            code, text = r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        code, text = e.code, e.read().decode()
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

print("\nRESULT:", "ALL PASSED" if not fails else "FAILED: " + ", ".join(fails))
sys.exit(1 if fails else 0)
