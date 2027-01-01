#!/usr/bin/env bash
# Package #4922: the Admin pages show the node's real state (Night Shift hours, pickers, sign-in cause, the
# Ask, Work and Admin buttons, the live KV pool). Needs Python with the dev extra, Node with npm, and the
# Chromium of desktop/electron's Playwright; no model, no GPU.
# est_minutes=10
set -u
cd "$(dirname "$0")/.." || exit 1
root=$PWD result=PASS
python=${RAGON_TEST_PYTHON:-python3}
home=$(mktemp -d) || exit 1
trap 'rm -rf -- "$home"' EXIT

step() { echo "== $1"; shift; "$@" || { echo "FAILED: $*"; result=FAIL; }; }
packages() { [ -d "$1/node_modules" ] || (cd "$1" && ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund); }
in_ui() { (cd "$root/desktop/ui" && "$@"); }
in_electron() { (cd "$root/desktop/electron" && "$@"); }

step "picker tests" env -u DREAMFERENCE_VLLM_HOST HOME="$home" PYTHONPATH="$root" \
    "$python" -m pytest -q -p no:cacheprovider tests/test_admin_picks.py tests/test_known_bugs.py
step "packages of desktop/ui" packages desktop/ui
step "packages of desktop/electron" packages desktop/electron
step "page types" in_ui npm run typecheck
step "main process types" in_electron npm run typecheck
step "page tests" in_ui npx vitest run src/admin/pages/night src/admin/AdminPassword.test.tsx \
    src/adminModes.window.test.tsx src/adminPrompt.window.test.tsx
step "sign-in tests" in_electron npx vitest run src/admin-forward.test.ts
step "live KV pool in a browser" in_ui env RAGON_PYTHON="$python" node --test src/admin/kvPool.e2e.mjs

echo "RUN-RESULT issue=4922 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
[ "$result" = PASS ]
