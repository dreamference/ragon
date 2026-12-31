#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5868 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# A test that names no time of its own gets this run's 1 ms and fails: the allowlist test names one.
copy_source ide/vscode desktop ragon-rs/web contracts dreamference/admin
cd "$fixture/source/ide/vscode"
install_js 2>&1 | tee "$RUN_EVIDENCE/vitest-deps.log"
npx vitest run test/bundle.test.ts -t 'imports nothing outside the allowlist' --testTimeout=1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 'imports nothing outside the allowlist' || exit 1
finish_run
