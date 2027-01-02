#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
test_tmpdir=${TMPDIR:-/tmp}
start_run 5216 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web ragon-rs/vectors/logging
cd "$fixture/source/desktop/electron"
install_js
selection='bug #5216'
TMPDIR="$test_tmpdir" npm test -- src/telemetry.test.ts -t "$selection" --maxWorkers=1 --reporter=json --outputFile="$RUN_EVIDENCE/telemetry.json"
expect_vitest_passes "$RUN_EVIDENCE/telemetry.json" 2 "$selection"
finish_run
