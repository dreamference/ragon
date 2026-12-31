#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac,windows scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5944 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1
cd "$fixture/source/desktop/electron" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
pattern='#5944 gives overlapping saves'
passes=1
if [[ $RUN_PLATFORM == windows ]]; then
    pattern='#5944'
    passes=2
fi
npm test -- src/memoryfiles.test.ts -t "$pattern" --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" "$passes" "$pattern" || exit 1
finish_run
