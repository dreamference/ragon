#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: the "Ragon is not installed" tests keep their meaning in a shell that names a launcher, as the Mac app build does.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4714 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
node node_modules/electron/install.js >> "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
# A path without a program: only the hooks of the tests keep it from the code under test.
RAGON_BIN="$fixture/no-launcher-here/ragon" npm test -- src/ipc-account.test.ts src/primary.test.ts \
    --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" || exit 1
check_vitest "$RUN_EVIDENCE/tests.json" 25 || exit 1
finish_run
