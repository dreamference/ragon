#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5936
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5936 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/desk-undo.test.ts -t '#5936' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 2 '#5936'
cd "$fixture/source/ragon-rs/desk"
cargo test -j8 --lib numbered_restore_refuses_a_snapshot_chosen_before_another_task | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" undo::tests::numbered_restore_refuses_a_snapshot_chosen_before_another_task
finish_run
