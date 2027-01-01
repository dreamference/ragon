#!/usr/bin/env bash
# Tracker #6926: the Mac schedule refusal test does not depend on what listens on the machine's port 3100.
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6926 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors contracts
cd "$fixture/source/desktop/electron"
selection="bug #6926"
# Require an ordinary Vitest case; an expected failure is not proof of a fix.
grep -Eq '^[[:space:]]*it\(.*bug #6926' src/automations.test.ts
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/automations.test.ts -t "$selection" --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 1 "$selection"
finish_run
