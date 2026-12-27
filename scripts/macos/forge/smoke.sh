#!/usr/bin/env bash
# Boots the BUILT forgejo on an ephemeral loopback port with a fresh app.ini and exercises it for
# real (audit row 161): the health endpoint answers, an admin created with the binary's own CLI
# gets a token, the API names the pinned version, and a private repository can be created and
# cloned over HTTP. A binary that does not start, rejects the app.ini keys, or breaks the API
# fails this step; the dry-run and the upstream tests do not run the shipped binary.
#
#   scripts/macos/forge/smoke.sh <forgejo binary>
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
bin="$(cd "$(dirname "${1:?forgejo binary}")" && pwd)/$(basename "$1")"
[[ -x "$bin" ]] || { echo "::error::$bin is not executable"; exit 2; }
# shellcheck source=forge.pin
. "${RAGON_FORGE_PIN:-$here/forge.pin}"

work="$(mktemp -d "${TMPDIR:-/tmp}/forge-smoke.XXXXXX")"
pid=""
cleanup() { [[ -n "$pid" ]] && kill "$pid" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT

port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
data="$work/data"
mkdir -p "$data/custom/conf" "$data/repos" "$data/log"
secret="$(python3 -c 'import secrets; print(secrets.token_urlsafe(48))')"
cat > "$data/custom/conf/app.ini" <<EOF
APP_NAME = Ragon forge smoke
RUN_MODE = prod
WORK_PATH = $data

[server]
PROTOCOL = http
DOMAIN = 127.0.0.1
HTTP_ADDR = 127.0.0.1
HTTP_PORT = $port
ROOT_URL = http://127.0.0.1:$port/
DISABLE_SSH = true
OFFLINE_MODE = true

[database]
DB_TYPE = sqlite3
PATH = $data/forgejo.db

[repository]
ROOT = $data/repos

[security]
INSTALL_LOCK = true
SECRET_KEY = $secret

[service]
DISABLE_REGISTRATION = true

[log]
MODE = file
ROOT_PATH = $data/log
EOF

# The API's version field must be exactly the version every node reports, "+" suffix included.
forge_version_matches() {
    python3 -c 'import json,sys; sys.exit(0 if str(json.loads(sys.argv[1]).get("version",""))==sys.argv[2] else 1)' "$1" "$2" 2>/dev/null
}
expected="${FORGE_TAG#v}+gitea-${FORGE_GITEA_VERSION:?not pinned in forge.pin}"

export FORGEJO_WORK_DIR="$data" GITEA_WORK_DIR="$data"
"$bin" migrate --config "$data/custom/conf/app.ini" >/dev/null
"$bin" admin user create --config "$data/custom/conf/app.ini" --admin --username smoke-admin \
    --password "$(python3 -c 'import secrets; print(secrets.token_urlsafe(24))')" \
    --email smoke@localhost.invalid --must-change-password=false >/dev/null
token="$("$bin" admin user generate-access-token --config "$data/custom/conf/app.ini" --username smoke-admin \
    --scopes all --raw)"
"$bin" web --config "$data/custom/conf/app.ini" >"$work/web.log" 2>&1 &
pid=$!

url="http://127.0.0.1:$port"
for _ in $(seq 1 60); do
    curl -fsS --noproxy '*' "$url/api/healthz" >/dev/null 2>&1 && break
    kill -0 "$pid" 2>/dev/null || { echo "::error::forgejo exited at start"; tail -n 30 "$work/web.log"; exit 1; }
    sleep 1
done
curl -fsS --noproxy '*' "$url/api/healthz" | grep -q '"status": *"pass"' \
    || { echo "::error::/api/healthz is not pass"; tail -n 30 "$work/web.log"; exit 1; }

auth=(-H "Authorization: token $token")
version="$(curl -fsS --noproxy '*' "$url/api/v1/version")"
forge_version_matches "$version" "$expected" \
    || { echo "::error::the API reports $version, not $expected"; exit 1; }
curl -fsS --noproxy '*' "${auth[@]}" "$url/api/v1/user" | grep -q '"login": *"smoke-admin"'
curl -fsS --noproxy '*' "${auth[@]}" -H 'Content-Type: application/json' \
    -d '{"name":"smoke","private":true,"auto_init":true,"default_branch":"main"}' \
    "$url/api/v1/user/repos" | grep -q '"private": *true'
# Private: an anonymous clone is refused, an authenticated one gives the README.
if git -c credential.helper= clone -q "$url/smoke-admin/smoke.git" "$work/anon" 2>/dev/null; then
    echo "::error::a private repository was cloned without a token"; exit 1
fi
git -c credential.helper= -c "http.extraHeader=Authorization: token $token" clone -q \
    "$url/smoke-admin/smoke.git" "$work/clone"
[[ -f "$work/clone/README.md" ]] || { echo "::error::the clone has no README.md"; exit 1; }
echo "forgejo $FORGE_TAG smoke: ok on port $port, the API reports $version"
