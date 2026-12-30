#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5165 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web/policy.json ragon-rs/vectors contracts website/src/languages.json scripts/ci/ssh_project_proof.sh
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="#5165"
npm test -- src/ssh-project-proof.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 1 "$selection"
finish_run
