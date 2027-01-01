#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared tools=git,cargo,npm,rsync,python3.11,xvfb-run
# covers: The one-time password sign-in and Admin mode against a real node, with no case skipped.
# The launcher under test is the kit's ragon; it must be built from this head.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 298 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux || exit 1
require_kit || exit 1
ragon=$(linux_launcher) || exit 1
# The distro Xvfb calls this absolute path even when Xvfb was unpacked into the fixture.
[[ -x /usr/bin/xkbcomp ]] || block_run 'Xvfb needs /usr/bin/xkbcomp'
prepare_run_python || exit 1
copy_source --exclude=./codex --exclude=./.git --exclude=./.venv .
cd "$fixture/source"
python3 -m pip install --no-input --no-cache-dir -e . > "$RUN_EVIDENCE/pip.log" 2>&1
mkdir -p "$fixture/real"
ln -s "$ragon" "$fixture/real/ragon"
ln -s "$(command -v ragon-admin)" "$fixture/real/ragon-admin"
# No compiler cache: its server would keep this fixture as its temporary folder after it is removed.
web=$(RUSTC_WRAPPER= desktop/electron/e2e/real/build-web.sh "$PWD" "$fixture/web-build" 2> "$RUN_EVIDENCE/web-build.log")
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund > "$RUN_EVIDENCE/npm-electron.log" 2>&1
npm run package > "$RUN_EVIDENCE/package.log" 2>&1
prepare_scripted_electron() {
    node node_modules/electron/install.js > "$RUN_EVIDENCE/electron-runtime.log" 2>&1
    local electron=$PWD/node_modules/electron/dist/electron
    prepare_linux_desktop_runtime "$electron"
    if ! linux_sandbox_works "$PWD/node_modules/electron/dist/chrome-sandbox"; then
        printf '#!/bin/sh\nexec "%s" --no-sandbox "$@"\n' "$electron" > "$fixture/electron-nosandbox"
        chmod +x "$fixture/electron-nosandbox"
        export RAGON_E2E_ELECTRON="$fixture/electron-nosandbox"
    fi
}
prepare_scripted_electron
env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS RAGON_E2E_REAL_NODE=1 RAGON_E2E_REAL_DIR="$fixture/real" \
    RAGON_E2E_PYTHON="$RUN_PYTHON" RAGON_E2E_WEB_BIN="$web" \
    xvfb-run -a npx playwright test -c e2e/playwright.config.ts --workers=1 --retries=0 --reporter=list real-node \
    > "$RUN_EVIDENCE/e2e.log" 2>&1
expect_playwright_passes "$RUN_EVIDENCE/e2e.log" 3
finish_run
