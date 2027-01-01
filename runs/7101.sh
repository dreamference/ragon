#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7101 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none host='"$(hostname -s)"

if [[ -z ${RAGON_EXPORT:-} ]]; then
    export_codex
    RAGON_EXPORT=$fixture/src/codex-rs
fi
cd "$RAGON_EXPORT"
name=worktree::tests::discard_refuses_a_same_size_edit_in_the_index_clock_tick
cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/launcher.log"
expect_cargo_pass "$RUN_EVIDENCE/launcher.log" "$name"
finish_run
