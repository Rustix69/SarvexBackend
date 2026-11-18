#!/bin/bash
# Rolls admin-svc with the order book snapshot job. Run ON the box:
#   ssh -t -i Sarvaex.pem ubuntu@98.86.111.238 'bash ~/deploy_admin_tracking.sh'
# Needs: migration 000033 applied, and the binary built at ~/margin-test/services/target/release/admin-svc.
# Adds ME_CORE_ADDR to the box compose file's admin-svc entry, rebuilds the image from the binary and
# recreates admin-svc. (gw-rest and gw-ws are rolled separately with roll2.sh.)
set -euo pipefail
SVC_DIR=~/sarvex-rust/services
BIN=~/margin-test/services/target/release/admin-svc
ENV_FILE=$SVC_DIR/.env
PSQL='docker exec -i sarvex-rust-postgres-1 sh -c "psql -U \$POSTGRES_USER -d \$POSTGRES_DB -tA"'

[ -x "$BIN" ] || { echo "missing $BIN: build admin-svc first"; exit 1; }
tbl=$(echo "SELECT to_regclass('admin.book_snapshots') IS NOT NULL" | eval "$PSQL")
[ "$tbl" = "t" ] || { echo "migration 000033 is not applied (admin.book_snapshots missing)"; exit 1; }
cd "$SVC_DIR"

# 1. Compose entry (backup first), only if ME_CORE_ADDR is missing from admin-svc.
if ! sed -n '/^  admin-svc:/,/^  [a-z-]*:$/p' docker-compose.yml | grep -q 'ME_CORE_ADDR'; then
  cp docker-compose.yml "docker-compose.yml.bak-admintrk-$(date +%Y%m%d%H%M)"
  python3 - <<'PY'
p = 'docker-compose.yml'
s = open(p).read()
anchor = "      ADMIN_IP_ALLOWLIST: ${ADMIN_IP_ALLOWLIST:-}\n"
assert s.count(anchor) == 1, "admin-svc ADMIN_IP_ALLOWLIST line not found exactly once"
open(p, 'w').write(s.replace(anchor, anchor + "      ME_CORE_ADDR: http://me-core:50054\n"))
PY
  echo "added ME_CORE_ADDR to docker-compose.yml"
fi

# 2. Image from the binary (same approach as deploy_admin_svc.sh), then recreate.
img=sarvex-rust-admin-svc
d=$(mktemp -d); cp "$BIN" "$d/bin"
printf 'FROM sarvex-rust-rfq-svc:latest\nCOPY bin /usr/local/bin/service\n' > "$d/Dockerfile"
docker tag $img:latest $img:pre-tracking 2>/dev/null || true
docker build -q -t $img:latest "$d" >/dev/null; rm -rf "$d"
docker compose up -d --no-deps --no-build --force-recreate admin-svc 2>&1 | tail -2
for i in $(seq 1 20); do
  sleep 2
  code=$(curl -s -m3 -o /dev/null -w '%{http_code}' localhost:18070/readyz || true)
  [ "$code" = 200 ] && break
done
echo "admin-svc /readyz: $code"
[ "$code" = 200 ] || { docker logs --tail 15 sarvex-rust-admin-svc-1 2>&1 | cut -c1-200; echo "rollback: docker tag $img:pre-tracking $img:latest && docker compose up -d --no-deps --no-build --force-recreate admin-svc"; exit 1; }
echo "done. Snapshots start within a minute: SELECT count(*), max(taken_at) FROM admin.book_snapshots;"
