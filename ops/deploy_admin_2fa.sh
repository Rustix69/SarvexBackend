#!/bin/bash
# Rolls admin-svc with two-factor sign-in and the optional IP allow-list. Run ON the box:
#   ssh -t -i Sarvaex.pem ubuntu@98.86.111.238 'bash ~/deploy_admin_2fa.sh'
# Needs: migration 000032 applied, and the binary built at ~/margin-test/services/target/release/admin-svc.
# Adds ADMIN_TOTP_KEY (random, kept in the box's .env, mode 600) and ADMIN_IP_ALLOWLIST (empty = anyone)
# to the box compose file, then rebuilds the image from the binary and recreates admin-svc.
# LOSING ADMIN_TOTP_KEY locks everyone who turned two-factor on out of the panel: keep a copy of .env.
set -euo pipefail
SVC_DIR=~/sarvex-rust/services
BIN=~/margin-test/services/target/release/admin-svc
ENV_FILE=$SVC_DIR/.env
PSQL='docker exec -i sarvex-rust-postgres-1 sh -c "psql -U \$POSTGRES_USER -d \$POSTGRES_DB -tA"'

[ -x "$BIN" ] || { echo "missing $BIN: build admin-svc first"; exit 1; }
col=$(echo "SELECT count(*) FROM information_schema.columns WHERE table_schema='admin' AND table_name='operators' AND column_name='totp_enabled'" | eval "$PSQL")
[ "$col" = "1" ] || { echo "migration 000032 is not applied (admin.operators.totp_enabled missing)"; exit 1; }
cd "$SVC_DIR"

# 1. Key in the secrets file; an existing key is never replaced.
touch "$ENV_FILE"; chmod 600 "$ENV_FILE"
if ! grep -q '^ADMIN_TOTP_KEY=' "$ENV_FILE"; then
  echo "ADMIN_TOTP_KEY=$(openssl rand -hex 32)" >> "$ENV_FILE"
  echo "generated ADMIN_TOTP_KEY in $ENV_FILE (back this file up)"
fi

# 2. Compose entry (backup first), only if the two lines are missing.
if ! grep -q 'ADMIN_TOTP_KEY' docker-compose.yml; then
  cp docker-compose.yml "docker-compose.yml.bak-admin2fa-$(date +%Y%m%d%H%M)"
  python3 - <<'PY'
p = 'docker-compose.yml'
s = open(p).read()
anchor = "      ADMIN_CORS_ORIGINS: ${ADMIN_CORS_ORIGINS:-https://sarvaex.com,https://www.sarvaex.com}\n"
assert s.count(anchor) == 1, "admin-svc CORS line not found exactly once"
add = "      ADMIN_TOTP_KEY: ${ADMIN_TOTP_KEY:-}\n      ADMIN_IP_ALLOWLIST: ${ADMIN_IP_ALLOWLIST:-}\n"
open(p, 'w').write(s.replace(anchor, anchor + add))
PY
  echo "added ADMIN_TOTP_KEY and ADMIN_IP_ALLOWLIST to docker-compose.yml"
fi

# 3. Image from the binary (same approach as deploy_admin_svc.sh), then recreate.
img=sarvex-rust-admin-svc
d=$(mktemp -d); cp "$BIN" "$d/bin"
printf 'FROM sarvex-rust-rfq-svc:latest\nCOPY bin /usr/local/bin/service\n' > "$d/Dockerfile"
docker tag $img:latest $img:pre-2fa 2>/dev/null || true
docker build -q -t $img:latest "$d" >/dev/null; rm -rf "$d"
docker compose up -d --no-deps --no-build --force-recreate admin-svc 2>&1 | tail -2
for i in $(seq 1 20); do
  sleep 2
  code=$(curl -s -m3 -o /dev/null -w '%{http_code}' localhost:18070/readyz || true)
  [ "$code" = 200 ] && break
done
echo "admin-svc /readyz: $code"
[ "$code" = 200 ] || { docker logs --tail 15 sarvex-rust-admin-svc-1 2>&1 | cut -c1-200; echo "rollback: docker tag $img:pre-2fa $img:latest && docker compose up -d --no-deps --no-build --force-recreate admin-svc"; exit 1; }
echo "done. Sign in at https://sarvaex.com/admin, press 'Two-factor: off' and follow the steps."
