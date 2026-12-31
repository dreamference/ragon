#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm,openssl
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6336 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
selection="#6336"
# The page's two answers, then the three of the app's main process, which alone knows what was sent.
for part in ui:src/admin/actionform.test.ts:2 electron:src/admin-forward.test.ts:3; do
    IFS=: read -r package file count <<< "$part"
    cd "$fixture/source/desktop/$package"
    install_js >"$RUN_EVIDENCE/npm-$package.log" 2>&1
    npm test -- "$file" -t "$selection" \
        --reporter=json --outputFile="$RUN_EVIDENCE/$package.json" >"$RUN_EVIDENCE/$package.log" 2>&1
    expect_vitest_passes "$RUN_EVIDENCE/$package.json" "$count" "$selection"
done
finish_run
