#!/usr/bin/env bash
# Demo reset + catalog trim + cross margin on 5 pairs. Run ON THE EC2 BOX:
#   bash ~/demo_reset.sh dry     # backup, stop services, run the SQL and ROLL BACK, show the checks, restart
#   bash ~/demo_reset.sh apply   # backup, stop, wipe, trim, reset me-core + NATS, start, health check
# Copy demo_reset_and_trim.sql next to this script (same folder). The platform is down for a few minutes.
set -euo pipefail
MODE="${1:-}"; [[ "$MODE" == dry || "$MODE" == apply ]] || { echo "usage: $0 dry|apply"; exit 1; }
HERE="$(cd "$(dirname "$0")" && pwd)"; SQL="$HERE/demo_reset_and_trim.sql"
[[ -f "$SQL" ]] || { echo "missing $SQL"; exit 1; }
cd ~/sarvex-rust/services
PSQL="docker compose exec -T postgres psql -U sarvex -d sarvex -v ON_ERROR_STOP=1"
APP="trade-bots gw-rest gw-ws order-router me-core-adapter position-svc risk-svc settlement-svc marketdata-svc rfq-svc oracle-svc ledger-svc refdata-svc me-core"

mkdir -p ~/backups; TS=$(date +%Y%m%d-%H%M%S)
exec > >(tee -a ~/demo_reset_$MODE.log) 2>&1
if [[ -n "${SKIP_BACKUP:-}" ]]; then
  echo "== 1. backup skipped (SKIP_BACKUP set); latest: $(ls -t ~/backups/pre-reset-*.dump | head -1)"
else
  echo "== 1. backup (takes ~20 min: the ledger tables are large)"
  docker compose exec -T postgres pg_dump -U sarvex -Fc \
    --exclude-table-data='orders.orders' --exclude-table-data='orders.fills' \
    --exclude-table-data='ledger.holds' --exclude-table-data='ledger.hold_operations' sarvex > ~/backups/pre-reset-$TS.dump
  ls -la ~/backups/pre-reset-$TS.dump
fi

echo "== 2. stop all services except postgres and nats"
docker compose stop $APP

if [[ "$MODE" == dry ]]; then
  echo "== 3. DRY RUN (rolls back)"
  (cat "$SQL"; echo "ROLLBACK;") | $PSQL
  echo "Dry run done and rolled back. Restarting services."
  docker compose up -d --no-build $APP
  exit 0
fi

echo "== 3. apply SQL"
(cat "$SQL"; echo "COMMIT;") | $PSQL

echo "== 4. reset the me-core journal and the NATS stream (they hold the old books and ~21M old events)"
docker compose rm -f -s me-core nats
docker volume rm sarvex-rust_me_core_state sarvex-rust_phase01_nats
docker compose up -d --no-build nats
sleep 5

echo "== 5. start everything"
docker compose up -d --no-build
sleep 25
docker compose ps --format 'table {{.Name}}\t{{.Status}}' | head -30

echo "== 6. checks"
curl -s "http://127.0.0.1:18080/v1/markets?limit=1" | head -c 200; echo
for p in 18062 18063 18065 18089; do printf "%s " $p; curl -s -o /dev/null -w "%{http_code}\n" "http://127.0.0.1:$p/health" || true; done
echo "Done. To roll back catalog/balances: restore ~/backups/pre-reset-$TS.dump (old orders are gone by design)."
