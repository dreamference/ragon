#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared tools=npm
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 2087 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/web/policy.json desktop contracts dreamference scripts docs tests pyproject.toml
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/ui-deps.log"
selection='renders_three_local_explore_screens_and_prefills_chat_with_zero_network|opens all three Explore screens from the drawer of a narrow window'
npm test -- src/ExploreView.test.tsx -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/explore.json"
expect_vitest_passes "$RUN_EVIDENCE/explore.json" 2 "$selection" || exit 1
npm test -- src/ide/absent.test.ts -t 'the stand-in has every name the panel'
finish_run
