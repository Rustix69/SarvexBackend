#!/bin/bash
# First-time (and repeat-safe) rollout of admin-svc on the EC2 box. Run ON the box, in a terminal:
#   ssh -t -i Sarvaex.pem ubuntu@98.86.111.238 'bash ~/deploy_admin_svc.sh'
# Needs: migration 000030 applied, and the binary built at ~/margin-test/services/target/release/admin-svc.
# The operator password is typed at the prompt (not echoed) and lives only in the box's .env until the
# first owner exists, then the script removes it and restarts the service.
set -euo pipefail
SVC_DIR=~/sarvex-rust/services
BIN=~/margin-test/services/target/release/admin-svc
ENV_FILE=$SVC_DIR/.env
PSQL='docker exec -i sarvex-rust-postgres-1 sh -c "psql -U \$POSTGRES_USER -d \$POSTGRES_DB -tA"'

[ -x "$BIN" ] || { echo "missing $BIN: build admin-svc first"; exit 1; }
tables=$(echo "SELECT to_regclass('admin.operators') IS NOT NULL" | eval "$PSQL")
[ "$tables" = "t" ] || { echo "migration 000030 is not applied (admin.operators missing)"; exit 1; }
cd "$SVC_DIR"

# 1. Compose entry (backup first).
if ! grep -q '^  admin-svc:' docker-compose.yml; then
  cp docker-compose.yml "docker-compose.yml.bak-admin-$(date +%Y%m%d%H%M)"
  python3 - <<'PY'
p = 'docker-compose.yml'
s = open(p).read()
entry = '''  admin-svc:
    build:
      context: ..
      dockerfile: services/Dockerfile
      args:
        SERVICE: admin-svc
    environment:
      DATABASE_URL: postgres://sarvex:sarvex@postgres:5432/sarvex
      ADMIN_JWT_SECRET: ${ADMIN_JWT_SECRET:?set ADMIN_JWT_SECRET}
      ADMIN_BOOTSTRAP_USERNAME: ${ADMIN_BOOTSTRAP_USERNAME:-}
      ADMIN_BOOTSTRAP_PASSWORD: ${ADMIN_BOOTSTRAP_PASSWORD:-}
      ADMIN_CORS_ORIGINS: ${ADMIN_CORS_ORIGINS:-https://sarvaex.com,https://www.sarvaex.com}
      ADMIN_TOTP_KEY: ${ADMIN_TOTP_KEY:-}
      ADMIN_IP_ALLOWLIST: ${ADMIN_IP_ALLOWLIST:-}
      HTTP_PORT: 8090
      RUST_LOG: info
    ports:
      - "127.0.0.1:18070:8090"

'''
i = s.index('  position-svc:')
open(p, 'w').write(s[:i] + entry + s[i:])
PY
  echo "added admin-svc to docker-compose.yml"
fi

# 2. Secrets file (mode 600). Existing values are kept.
touch "$ENV_FILE"; chmod 600 "$ENV_FILE"
grep -q '^ADMIN_JWT_SECRET=' "$ENV_FILE" || echo "ADMIN_JWT_SECRET=$(openssl rand -hex 32)" >> "$ENV_FILE"
owners=$(echo "SELECT count(*) FROM admin.operators" | eval "$PSQL")
if [ "$owners" = "0" ]; then
  [ -t 0 ] || { echo "no terminal to prompt on: run with ssh -t"; exit 1; }
  read -rp "Username for the first owner [admin]: " u; u=${u:-admin}
  read -rsp "Password (12+ characters, not shown): " p1; echo
  read -rsp "Password again: " p2; echo
  [ "$p1" = "$p2" ] || { echo "passwords differ"; exit 1; }
  sed -i '/^ADMIN_BOOTSTRAP_/d' "$ENV_FILE"
  { echo "ADMIN_BOOTSTRAP_USERNAME=$u"; echo "ADMIN_BOOTSTRAP_PASSWORD=$p1"; } >> "$ENV_FILE"
fi

# 3. Image from the existing runtime image (same approach as roll2.sh), then start.
img=sarvex-rust-admin-svc
d=$(mktemp -d); cp "$BIN" "$d/bin"
printf 'FROM sarvex-rust-rfq-svc:latest\nCOPY bin /usr/local/bin/service\n' > "$d/Dockerfile"
docker build -q -t $img:latest "$d" >/dev/null; rm -rf "$d"
docker compose up -d --no-deps --no-build admin-svc 2>&1 | tail -2
for i in $(seq 1 20); do
  sleep 2
  code=$(curl -s -m3 -o /dev/null -w '%{http_code}' localhost:18070/readyz || true)
  [ "$code" = 200 ] && break
done
echo "admin-svc /readyz: $code"
[ "$code" = 200 ] || { docker logs --tail 15 sarvex-rust-admin-svc-1 2>&1 | cut -c1-200; exit 1; }

# 4. Once the owner exists, drop the password from the environment and restart.
owners=$(echo "SELECT count(*) FROM admin.operators" | eval "$PSQL")
if [ "$owners" -ge 1 ] && grep -q '^ADMIN_BOOTSTRAP_PASSWORD=' "$ENV_FILE"; then
  sed -i '/^ADMIN_BOOTSTRAP_/d' "$ENV_FILE"
  docker compose up -d --no-deps --no-build --force-recreate admin-svc 2>&1 | tail -1
  sleep 4
  echo "bootstrap password removed from $ENV_FILE; owners: $owners"
fi
echo "done. Next: add the nginx /admin/v1/ location (see docs) and open https://sarvaex.com/admin"
