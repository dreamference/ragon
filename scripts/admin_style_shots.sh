#!/usr/bin/env bash
# Renders the Admin pages and the settings page headless on the desktop machine (see the .mjs).
# Usage: scripts/admin_style_shots.sh <out-dir> <label> [repo-root]
set -euo pipefail
HOST=${SHOTS_HOST:-desktop}   # an ssh alias of a machine with a display
[[ "${2:-}" =~ ^[A-Za-z0-9._-]+$ ]] || { echo "label: letters, digits, . _ - only" >&2; exit 2; }
OUT=${1:?out dir}; LABEL=${2:?label}; ROOT=${3:-$(cd "$(dirname "$0")/.." && pwd)}
SCRIPTS=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"
rsync -a --delete --exclude node_modules --exclude dist "$ROOT/desktop/ui/" $HOST:shots-ui/
scp -q "$SCRIPTS/admin_style_shots.mjs" $HOST:shots-ui/shots.mjs
ssh "$HOST" "bash -s" <<R
set -e; cd shots-ui
# the box's node is 18; vite and playwright need 20+, so a private node 22 comes from npm
node_package="node-linux-\$(node -p 'process.arch')"
mkdir -p ~/shots-node; npm i --ignore-scripts --silent --prefix ~/shots-node "\$node_package@22"
export PATH=\$HOME/shots-node/node_modules/\$node_package/bin:\$PWD/node_modules/.bin:\$PATH
[ -x node_modules/.bin/vite ] && [ -d node_modules/playwright-core ] || { rm -rf node_modules; npm ci --ignore-scripts --silent; npm i --ignore-scripts --no-save --silent playwright-core; }
mkdir -p ../shots-out
(setsid nohup vite --port 5199 --host 127.0.0.1 >/tmp/shots-vite.log 2>&1 < /dev/null & echo \$! > /tmp/shots-vite.pid); sleep 8
node shots.mjs ../shots-out '$LABEL'
kill \$(cat /tmp/shots-vite.pid) || true
R
rsync -a $HOST:shots-out/ "$OUT/"; ls "$OUT"
