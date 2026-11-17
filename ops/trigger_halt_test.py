#!/usr/bin/env python3
"""Production test for fix 1 of FIXES_2026-11-16: a stop crossed as the exchange halts is HELD,
not rejected, and fires after trading resumes.

WARNING: puts the exchange in CANCEL_ONLY (new orders refused for everyone). Run in a quiet moment.
The halt lasts a few seconds per attempt, and about 90 seconds in the attempt that works.
The exchange is ALWAYS reopened at the end (also on Ctrl+C or an error). If this script is killed
hard, reopen by hand:
    ssh -i Sarvaex.pem ubuntu@98.86.111.238 'docker exec sarvex-rust-order-router-1 /usr/local/bin/service exchange-mode open --by ops'

Usage:
    ops/trigger_halt_test.py --preflight        # read-only: ssh works, exchange OPEN, futures book ok
    ops/trigger_halt_test.py                    # the test

Why a race: trades stop during a halt, so a stop can only be crossed in the instant before one starts.
The halt command itself takes about 3-4 s to land (ssh, docker exec, the router's 1 s pickup), so it is launched
~3.5 s ahead of the crossing trade; the lead adapts between attempts.
  * stop fired before the halt took effect -> reopen, retry (the path under test was not reached)
  * the crossing trade was refused by the halt -> reopen, cancel the stop, retry with a shorter lead
  * the stop is caught pending -> hold for 75 s (longer than the old 60 s retry window), must still
    be TRIGGER_PENDING (never TRIGGER_REJECTED); reopen; it must fire and fill.
Uses two throwaway u_apitest_* demo users and about 1 USDC of demo money.
"""
import argparse, json, secrets, subprocess, sys, threading, time, urllib.request, urllib.error

p = argparse.ArgumentParser()
p.add_argument("--api", default="https://api.sarvaex.com")
p.add_argument("--futures-ticker", default="SXF-FFUB-26DEC")
p.add_argument("--host", default="ubuntu@98.86.111.238")
p.add_argument("--key", default="/home/rustix/Quant Insider/sarvaex/Sarvaex.pem")
p.add_argument("--attempts", type=int, default=10)
p.add_argument("--hold-seconds", type=int, default=75)
p.add_argument("--lead", type=float, default=3.0, help="seconds the halt command is launched before the crossing trade")
p.add_argument("--preflight", action="store_true")
args = p.parse_args()
RUN = str(int(time.time()))
FT = args.futures_ticker
ROUTER = "docker exec sarvex-rust-order-router-1 /usr/local/bin/service exchange-mode"


def call(method, path, body=None, token=None, key=None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = "Bearer " + token
    if key:
        headers["Idempotency-Key"] = key
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(args.api + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            code, text = r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        code, text = e.code, e.read().decode()
    except (TimeoutError, urllib.error.URLError, OSError) as e:
        code, text = 0, json.dumps({"transport_error": str(e)})
    try:
        return code, json.loads(text)
    except Exception:
        return code, {"raw": text[:200]}


def ssh(remote_cmd, timeout=40):
    r = subprocess.run(["ssh", "-i", args.key, "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", args.host, remote_cmd],
                       capture_output=True, text=True, timeout=timeout)
    return r.returncode, (r.stdout + r.stderr)


def mode():
    rc, out = ssh(f"{ROUTER} show")
    for line in out.splitlines():
        if line.startswith("exchange mode now"):
            return line.split(":", 1)[1].strip()
    return None


def set_mode(m):
    if m == "OPEN":
        return ssh(f"{ROUTER} open --by ops")
    return ssh(f"{ROUTER} cancel-only --message 'trigger halt test' --by ops")


def touch(tries=20):
    bid = ask = None
    for _ in range(tries):
        _, book = call("GET", f"/v1/markets/{FT}/orderbook?depth=3")
        ask = (book.get("asks") or [{}])[0].get("price_ticks")
        bid = (book.get("bids") or [{}])[0].get("price_ticks")
        if ask and bid:
            break
        time.sleep(1.5)
    return bid, ask


def say(msg):
    print(f"[{time.strftime('%H:%M:%S')}] {msg}", flush=True)


# ---------------------------------------------------------------- preflight
m = mode()
bid, ask = touch()
tick_info = call("GET", f"/v1/markets/{FT}")[1]
say(f"exchange mode: {m}; {FT} bid {bid} / ask {ask}; state {tick_info.get('state')} (3 = OPEN)")
if m != "OPEN":
    sys.exit("exchange is not OPEN: nothing to test (and nothing changed)")
if not (bid and ask and ask - bid >= 2 * (tick_info.get("tick_size") or 1)):
    sys.exit("futures spread under two ticks: no trigger price fits between bid and ask")
if args.preflight:
    say("preflight OK (nothing was changed)")
    sys.exit(0)


def new_user(tag):
    u = f"u_apitest_{tag}_{RUN}"
    _, js = call("POST", "/v1/auth/register", {"name": "Halt Test", "user_id": u, "email": f"{u}@example.com",
                 "password": secrets.token_urlsafe(18)})
    tok = js.get("token")
    call("POST", "/v1/demo/deposits/credit", {"amount_usdc": 2000, "note": "halt test"}, tok, f"halt-fund-{tag}-{RUN}")
    return tok


ta, tb = new_user("ha"), new_user("hb")
if not (ta and tb):
    sys.exit("could not register the throwaway users")
say("two throwaway users ready")

results = []


def order_status(oid, tok):
    return call("GET", f"/v1/orders/{oid}", token=tok)[1]


def wait_status(oid, tok, wanted, seconds):
    end = time.time() + seconds
    st = {}
    while time.time() < end:
        st = order_status(oid, tok)
        if st.get("status") in wanted:
            return st
        time.sleep(0.5)
    return st


def attempt(n, lead):
    """Returns ('held'|'fired_early'|'halt_first'|'no_fill'|'retry_same', stop_id) or ('error', msg)."""
    # Start every attempt flat, so margin never runs out (attempt 5 of the first run hit "insufficient funds").
    for tok, tag in ((ta, "a"), (tb, "b")):
        call("POST", f"/v1/positions/{FT}/close", {}, tok, f"halt-flat-{tag}-{RUN}-{n}")
    bid, ask = touch()
    if not (bid and ask and ask - bid >= 2):
        return "error", "spread too small"
    code, js = call("POST", "/v1/orders", {"client_order_id": f"halt-open-{RUN}-{n}", "ticker": FT, "side": "LONG", "action": "BUY",
                    "order_type": "LIMIT", "price_ticks": ask, "count": 1, "tif": "IOC"}, ta, f"halt-open-{RUN}-{n}")
    if code != 200 or not js.get("fills"):
        return "error", f"A could not open a long: {code} {js}"
    bid, ask = touch()
    trigger = (bid + ask) // 2
    code, js = call("POST", "/v1/orders", {"client_order_id": f"halt-stop-{RUN}-{n}", "ticker": FT, "side": "LONG", "action": "SELL",
                    "order_type": "STOP_MARKET", "trigger_price_ticks": trigger, "count": 1}, ta, f"halt-stop-{RUN}-{n}")
    sid = (js.get("order") or {}).get("order_id", "")
    if "TRIGGER_ALREADY_CROSSED" in json.dumps(js):
        return "retry_same", None  # the bots moved the price between the quote and the stop: nothing halted yet
    if code != 200 or not sid.startswith("trg_"):
        return "error", f"stop not placed: {code} {js}"
    say(f"attempt {n}: stop {sid} at {trigger} (bid {bid}/ask {ask}); halt leads the crossing trade by {lead:.2f}s")
    halt = {}
    t = threading.Thread(target=lambda: halt.update(res=set_mode("CANCEL_ONLY")))
    t.start()
    time.sleep(lead)
    code, js = call("POST", "/v1/orders", {"client_order_id": f"halt-move-{RUN}-{n}", "ticker": FT, "side": "SHORT", "action": "BUY",
                    "order_type": "LIMIT", "price_ticks": bid, "count": 1, "tif": "IOC"}, tb, f"halt-move-{RUN}-{n}")
    traded = code == 200 and bool(js.get("fills"))
    t.join()
    say(f"  crossing trade {'filled' if traded else 'was refused: ' + json.dumps(js)[:120]}; halt command: {halt.get('res', ('?', ''))[0]}")
    if not traded and "insufficient funds" in json.dumps(js).lower():
        return "error", f"B has no margin left: {json.dumps(js)[:160]}"
    if not traded and "EXCHANGE_" in json.dumps(js):
        return "halt_first", sid   # the halt took effect before the crossing trade: lead too long
    if not traded:
        return "no_fill", sid      # market blip (bid moved, nothing to hit): says nothing about timing
    st = wait_status(sid, ta, ("TRIGGER_FIRED", "TRIGGER_REJECTED"), 3)
    say(f"  stop status 3s after the halt: {st.get('status')} held_reason={st.get('held_reason')}")
    if st.get("status") == "TRIGGER_FIRED":
        return "fired_early", sid
    return "held", sid


def tidy():
    for tok, tag in ((ta, "a"), (tb, "b")):
        call("POST", "/v1/orders/cancel-all", {"ticker": FT}, tok, f"halt-tidyc-{tag}-{RUN}-{time.time_ns()}")
        call("POST", f"/v1/positions/{FT}/close", {}, tok, f"halt-tidy-{tag}-{RUN}-{time.time_ns()}")


def reopen():
    for _ in range(3):
        set_mode("OPEN")
        time.sleep(1.5)
        if mode() == "OPEN":
            return True
    return False


ok = False
verdict = "NOT RUN"
try:
    lead = args.lead
    lo = hi = None  # lo: longest lead known to be too SHORT (stop fired first); hi: shortest known too LONG
    for n in range(1, args.attempts + 1):
        outcome, info = attempt(n, lead)
        if outcome == "error":
            verdict = f"ERROR: {info}"
            break
        if outcome == "held":
            sid = info
            say(f"stop caught by the halt. Holding for {args.hold_seconds}s (the old code rejected it after 60s)...")
            held_ok = True
            end = time.time() + args.hold_seconds
            last = None
            while time.time() < end:
                st = order_status(sid, ta)
                last = (st.get("status"), st.get("held_reason"), st.get("reject_code"))
                if st.get("status") in ("TRIGGER_REJECTED", "TRIGGER_FIRED", "TRIGGER_CANCELLED"):
                    held_ok = False
                    break
                time.sleep(5)
            say(f"after the hold: {last}")
            if not held_ok:
                verdict = f"FAIL: the stop left the pending state during the halt: {last}"
                break
            say("reopening the exchange...")
            if not reopen():
                verdict = "FAIL: could not confirm the exchange reopened (REOPEN BY HAND)"
                break
            st = wait_status(sid, ta, ("TRIGGER_FIRED", "TRIGGER_REJECTED"), 30)
            fired = st.get("fired_order_id")
            filled = {}
            if fired:
                filled = wait_status(fired, ta, ("FILLED", "PARTIAL"), 15)
            say(f"after reopening: {st.get('status')}; fired order {fired}: {filled.get('status')}")
            if st.get("status") == "TRIGGER_FIRED" and filled.get("status") in ("FILLED", "PARTIAL"):
                ok = True
                how = "claimed before the halt, then held" if last and last[1] else "left pending while the exchange was halted (nothing claimed)"
                verdict = f"PASS: stop survived a {args.hold_seconds}s halt ({how}), fired after reopening and filled"
            else:
                verdict = f"FAIL: after reopening the stop is {st.get('status')} / order {filled.get('status')}"
            break
        # Path not reached. retry_same happens before any halt was launched; the others need a reopen.
        if outcome != "retry_same":
            say("  path not reached; reopening and retrying")
            if not reopen():
                verdict = "FAIL: could not confirm the exchange reopened (REOPEN BY HAND)"
                break
            if outcome in ("halt_first", "no_fill"):
                call("POST", "/v1/orders/cancel-all", {"ticker": FT}, ta, f"halt-ca-{RUN}-{n}")
        if outcome == "fired_early":
            lo = lead if lo is None else max(lo, lead)
        elif outcome == "halt_first":
            hi = lead if hi is None else min(hi, lead)
        if lo is not None and hi is not None and hi - lo < 0.06:
            lo, hi = lo - 0.25, hi + 0.25  # timings drift: widen and keep bisecting
        if lo is not None and hi is not None:
            lead = (lo + hi) / 2
        elif lo is not None:
            lead = lo + 0.5
        elif hi is not None:
            lead = max(0.0, hi - 0.5)
        say(f"  window so far: too short <= {lo}, too long >= {hi}; next lead {lead:.2f}s")
        time.sleep(2)
    else:
        verdict = "INCONCLUSIVE: the halt never landed between the crossing trade and the engine; try again (or raise --attempts)"
finally:
    say("making sure the exchange is OPEN...")
    reopened = reopen()
    say(f"exchange OPEN: {reopened}")
    tidy()
    say("positions closed and orders cancelled for both test users")

print("\nRESULT:", verdict)
sys.exit(0 if ok else 1)
