#!/bin/bash
# Adds the /admin/v1/ proxy to the sarvex-api nginx site. Run ON the box with sudo:
#   ssh -t -i Sarvaex.pem ubuntu@98.86.111.238 'sudo bash ~/add_admin_nginx.sh'
# Backs up first, tests the config, restores the backup if the test fails, reloads only on success.
set -euo pipefail
CONF=/etc/nginx/sites-enabled/sarvex-api
BACKUP=/home/ubuntu/backups/sarvex-api.nginx.bak-admin-$(date +%Y%m%d%H%M)
if grep -q 'location \^~ /admin/v1/' "$CONF"; then echo "already present"; exit 0; fi
cp "$CONF" "$BACKUP"   # kept outside sites-enabled so nginx never loads it
python3 - "$CONF" <<'PY'
import sys
p = sys.argv[1]
s = open(p).read()
block = '''    location ^~ /admin/v1/ {
        proxy_pass http://127.0.0.1:18070;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        client_max_body_size 256k;
        proxy_connect_timeout 5s;
        proxy_send_timeout 30s;
        proxy_read_timeout 30s;
    }

'''
marker = '    location / {\n'
assert s.count(marker) == 1, 'unexpected nginx layout'
open(p, 'w').write(s.replace(marker, block + marker))
PY
if nginx -t; then
  systemctl reload nginx
  echo "nginx reloaded; backup at $BACKUP"
else
  cp "$BACKUP" "$CONF"
  echo "nginx -t failed: restored the previous config"; exit 1
fi
