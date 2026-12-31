#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=node,npm,cargo
# covers: Choosing this computer as a primary with no account offers the first-account form.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5422 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The launcher's look says whether the primary is this computer.
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
test_name=a_look_says_whether_the_primary_is_this_computer
cargo test --release -p ragon-launcher --test auth_commands -- --exact "$test_name" 2>&1 | tee "$RUN_EVIDENCE/look.log"
expect_cargo_pass "$RUN_EVIDENCE/look.log" "$test_name"
# The main process must pass the launcher's locality to the renderer.
cd "$fixture/source/desktop/electron"
install_js
selection='passes on whether the primary is this computer'
npm test -- src/primary.test.ts -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/electron-5422.json"
expect_vitest_passes "$RUN_EVIDENCE/electron-5422.json" 1 "$selection"
# The window offers the form for it.
cd "$fixture/source/desktop/ui"
install_js
selection='offers first-account creation on the selected local primary'
npm test -- src/AppPrimary.test.tsx -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/5422.json"
expect_vitest_passes "$RUN_EVIDENCE/5422.json" 1 "$selection"
finish_run
