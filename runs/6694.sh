#!/usr/bin/env bash
# est_minutes=10 needs=none platform=mac,linux scope=shared kit=none tools=git,node,npm,npx
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6694}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6694 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
runner=()
if [[ $(uname -s) == Linux && -z ${DISPLAY:-} ]]; then
    command -v xvfb-run >/dev/null || block_run "no display and no xvfb-run"
    runner=(xvfb-run -a)
fi
copy_source --exclude=./codex .
unset GIT_CONFIG_GLOBAL XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
cd "$fixture/source/desktop/ui"
npm ci --no-audit --no-fund
cd "$fixture/source/desktop/electron"
npm ci --no-audit --no-fund
node node_modules/electron/install.js
npm run package
${runner[@]+"${runner[@]}"} npx playwright test -c e2e/playwright.config.ts --workers=1 --reporter=list \
    backlog-28 cloud-environment -g 'B28:|1162 a started|1162 a cloud task older' 2>&1 | tee "$RUN_EVIDENCE/playwright.log"
expect_playwright_passes "$RUN_EVIDENCE/playwright.log" 3
finish_run
