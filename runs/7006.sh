#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
# Exercise the deliberately delayed launcher and the affected session transport cases.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 7006 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ide/vscode ragon-rs/web/policy.json ragon-rs/web/admin-rest.json ragon-rs/web/vectors contracts
cd "$fixture/source/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
pattern="writeAirgappedDefault|container request and applied diff cross the session transport|\.cmd through the system's shell"
./node_modules/.bin/vitest run src/airgap-cli.test.ts src/extension.test.ts src/node.test.ts src/session.test.ts \
    --maxWorkers=2 --testTimeout=5000 --retry=0 -t "$pattern" --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json" \
    >"$RUN_EVIDENCE/vitest.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 10 "$pattern"
finish_run
