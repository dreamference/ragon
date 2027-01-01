#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=git,node,npm,xvfb-run
# Exercise the packaged desktop hand-off with two disposable checkouts.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6999 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json ragon-rs/web/static/design.css
cd "$fixture/source/desktop"
npm ci --ignore-scripts --prefix ui --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
cd electron
npm ci --ignore-scripts --no-audit --no-fund >>"$RUN_EVIDENCE/npm.log" 2>&1
npm run package >"$RUN_EVIDENCE/package.log" 2>&1
xvfb-run -a ./node_modules/.bin/playwright test -c e2e/playwright.config.ts phase2.e2e.ts \
    -g '7 worktrees:' --reporter=list 2>&1 | tee "$RUN_EVIDENCE/playwright.log"
expect_playwright_passes "$RUN_EVIDENCE/playwright.log" 1
finish_run
