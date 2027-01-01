#!/usr/bin/env bash
# The desktop app's settings page, packaged and driven by the Electron e2e on the desktop machine
# (display :0, windows hidden). Usage: scripts/admin_style_app_shots.sh <out-dir> <label> [repo-root]
set -euo pipefail
HOST=${SHOTS_HOST:-desktop}   # an ssh alias of a machine with a display
[[ "${2:-}" =~ ^[A-Za-z0-9._-]+$ ]] || { echo "label: letters, digits, . _ - only" >&2; exit 2; }
OUT=${1:?out dir}; LABEL=${2:?label}; ROOT=${3:-$(cd "$(dirname "$0")/.." && pwd)}
mkdir -p "$OUT"
rsync -a --delete --exclude node_modules --exclude .vite --exclude out --exclude dist --exclude results "$ROOT/desktop/" $HOST:shots-app/
ssh "$HOST" "mkdir -p ragon-rs/web"; rsync -a "$ROOT/ragon-rs/web/policy.json" $HOST:ragon-rs/web/
ssh "$HOST" "bash -s" <<R
set -e; cd shots-app
node_package="node-linux-\$(node -p 'process.arch')"
mkdir -p ~/shots-node; npm i --ignore-scripts --silent --prefix ~/shots-node "\$node_package@22" npm@11
export PATH=\$HOME/shots-node/node_modules/\$node_package/bin:\$HOME/shots-node/node_modules/.bin:\$PATH
for d in ui electron; do (cd \$d; [ -d node_modules ] || npm ci --ignore-scripts --silent); done
cd electron; rm -rf .vite out; npm run package >/tmp/shots-package.log 2>&1 || { tail -20 /tmp/shots-package.log; exit 1; }
rm -rf ../../shots-app-out; SHOTS_OUT=\$HOME/shots-app-out SHOTS_LABEL='$LABEL' E2E_HEADLESS=1 DISPLAY=:0 npx playwright test -c e2e/playwright.config.ts admin-style-shots 2>&1 | tail -15
R
rsync -a $HOST:shots-app-out/ "$OUT/"; ls "$OUT"
