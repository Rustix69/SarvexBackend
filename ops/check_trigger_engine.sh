#!/bin/sh
# Exits non-zero when the trigger engine inside gw-rest has stopped completing passes.
# Use from cron or a monitor; one line of output either way.
#
#   ops/check_trigger_engine.sh                       # http://127.0.0.1:18080
#   GW_REST_URL=http://gw-rest:8080 ops/check_trigger_engine.sh
#   STALE_SECONDS=10 ops/check_trigger_engine.sh      # default 5
set -eu
url="${GW_REST_URL:-http://127.0.0.1:18080}"
stale="${STALE_SECONDS:-5}"
metrics=$(curl -fsS --max-time 5 "$url/metrics") || { echo "CRITICAL: gw-rest /metrics unreachable at $url"; exit 2; }
age=$(printf '%s\n' "$metrics" | awk '/^sarvex_trigger_engine_last_pass_age_seconds/ {print $2; exit}')
if [ -z "$age" ]; then
  echo "CRITICAL: no trigger engine metric (gw-rest older than this check?)"; exit 2
fi
if awk -v a="$age" 'BEGIN { exit !(a < 0) }'; then
  echo "CRITICAL: trigger engine has never completed a pass"; exit 2
fi
if awk -v a="$age" -v s="$stale" 'BEGIN { exit !(a > s) }'; then
  echo "CRITICAL: trigger engine last pass ${age}s ago (limit ${stale}s): stops are not firing"; exit 2
fi
echo "OK: trigger engine last pass ${age}s ago"
