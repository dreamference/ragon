#!/bin/bash
# Builds the same bundle the signed-in web server embeds and checks its Safari 15.4 syntax.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5714 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The production build typechecks test files too, including these shared fixtures.
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
    contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json || exit 1
cd "$fixture/source/desktop/ui"
export HOME="$fixture" npm_config_cache="$fixture/npm-cache"
npm ci --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/imports.test.ts src/safari-compat.test.ts | tee "$RUN_EVIDENCE/short-paths.log"
npm run build 2>&1 | tee "$RUN_EVIDENCE/build.log"
grep -Fq 'Safari 15.4 syntax check passed for all JavaScript bundles' "$RUN_EVIDENCE/build.log"
finish_run
