#!/bin/sh
# Cron wrapper: runs the trigger-engine check and writes to the log ONLY when it fails.
#   * * * * * /usr/local/bin/sarvex-watch-trigger-engine
LOG="${TRIGGER_WATCH_LOG:-$HOME/logs/trigger-engine.log}"
mkdir -p "$(dirname "$LOG")"
out=$(/usr/local/bin/sarvex-check-trigger-engine 2>&1) || echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) $out" >> "$LOG"
