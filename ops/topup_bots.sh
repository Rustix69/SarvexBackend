#!/usr/bin/env bash
# Usage: ops/topup_bots.sh <usdc_per_bot> [bot numbers...]   (default: all 30)
# Max 1,000,000 USDC per call (gateway rejects more with 400). Run on the prod box.
set -u
AMOUNT="${1:?usdc per bot}"; shift
BOTS=("$@"); [ ${#BOTS[@]} -eq 0 ] && BOTS=($(seq 1 30))
API="${API:-https://api.sarvaex.com}"
TS=$(date +%s); ok=0; bad=0
for n in "${BOTS[@]}"; do
  U=$(printf 'u_bot_%03d' "$((10#$n))")
  TOKEN=$(curl -fsS -X POST "$API/v1/auth/login" -H 'content-type: application/json' \
    -d "{\"user_id\":\"$U\"}" | python3 -c 'import sys,json;print(json.load(sys.stdin)["token"])') || { bad=$((bad+1)); continue; }
  if curl -fsS -o /dev/null -X POST "$API/v1/demo/deposits/credit" \
      -H "authorization: Bearer $TOKEN" -H "Idempotency-Key: topup-$TS-$U" \
      -H 'content-type: application/json' \
      -d "{\"amount_usdc\":$AMOUNT,\"note\":\"bot top-up\"}"; then ok=$((ok+1)); else bad=$((bad+1)); fi
done
echo "done: $ok funded, $bad failed, $AMOUNT USDC each"
