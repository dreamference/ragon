#!/usr/bin/env bash
# est_minutes=12 needs=none platform=mac,linux scope=platform-specific kit=none tools=git,node,npm,npx
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6692}"
case $(uname -s) in Darwin) default_platform=mac ;; *) default_platform=linux ;; esac
export RUN_PLATFORM="${RUN_PLATFORM:-$default_platform}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6692 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) != Darwin ]] || require_mac_session || block_run "no signed-in session on this Mac"
copy_source desktop ragon-rs/web
unset GIT_CONFIG_GLOBAL XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
cd "$fixture/source/desktop/ui"
install_js
cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund
node node_modules/electron/install.js
runner=()
if [[ $(uname -s) == Linux ]]; then
    electron_bin="$PWD/node_modules/electron/dist/electron"
    prepare_linux_desktop_runtime "$electron_bin"
    if [[ -z ${RAGON_E2E_ELECTRON:-} ]] && ! linux_sandbox_works "$PWD/node_modules/electron/dist/chrome-sandbox"; then
        printf '#!/bin/sh\nexec "%s" --no-sandbox "$@"\n' "$electron_bin" > "$fixture/electron-nosandbox"
        chmod +x "$fixture/electron-nosandbox"
        export RAGON_E2E_ELECTRON="$fixture/electron-nosandbox"
    fi
    if [[ -z ${DISPLAY:-} ]]; then
        command -v xvfb-run >/dev/null || block_run "no display and no xvfb-run"
        runner=(xvfb-run -a)
    fi
fi
npm run package
${runner[@]+"${runner[@]}"} npx playwright test -c e2e/playwright.config.ts --workers=1 --reporter=list \
    chat-match ui-nav backlog-45 backlog-6 -g 'R23:|R12, R13|R15, R16|R26:|measured look|B45:|B6: the first run' 2>&1 | tee "$RUN_EVIDENCE/playwright.log"
expect_playwright_passes "$RUN_EVIDENCE/playwright.log" 7
finish_run
