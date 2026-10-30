#!/usr/bin/env bash
# Top up the 30 trade bots (u_bot_001..030) with demo USDC through the public demo-credit endpoint. Run ON THE EC2 BOX.
#   bash ~/fund_bots.sh [amount_usdc]     # default 1,000,000 per bot (the endpoint's cap per call)
# The Idempotency-Key is per bot and per amount, so running it twice with the same amount does nothing the second time.
set -euo pipefail
AMOUNT="${1:-1000000}"
API=http://127.0.0.1:18080
for i in $(seq -w 1 30); do
  U="u_bot_0$i"
  TOKEN=$(curl -s -m 10 -X POST "$API/v1/auth/login" -H 'content-type: application/json' -d "{\"user_id\":\"$U\"}" | python3 -c 'import sys,json; print(json.load(sys.stdin)["token"])')
  CODE=$(curl -s -m 10 -o /dev/null -w '%{http_code}' -X POST "$API/v1/demo/deposits/credit" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' -H "Idempotency-Key: bot-topup-$AMOUNT:$U" \
    -d "{\"amount_usdc\":$AMOUNT,\"note\":\"Trade bot top-up\"}")
  echo "$U +$AMOUNT USDC -> HTTP $CODE"
done
