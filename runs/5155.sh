#!/usr/bin/env bash
# est_minutes=60 needs=none platform=linux kit=none
# The seven review points of tracker #5155: a worktree with a live writer in it stays and one a crash left is removed, an open session
# leaves an idle replica to a benchmark run, an app left unrestored says what to do, and the sync memory
# tests catch a whole-file read. Most of the time is the launcher build.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5155 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux

prepare_run_python
export_codex
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/worktree.test.ts -t 'a worktree with a session at work' --reporter=json \
    --outputFile="$RUN_EVIDENCE/desktop.json" 2>&1 | tee "$RUN_EVIDENCE/desktop.log"
expect_vitest_passes "$RUN_EVIDENCE/desktop.json" 20 'a worktree with a session at work'
npm test -- src/main-router.test.ts -t "worktree/remove asks the app's own server" --reporter=json \
    --outputFile="$RUN_EVIDENCE/router.json" 2>&1 | tee "$RUN_EVIDENCE/router.log"
expect_vitest_passes "$RUN_EVIDENCE/router.json" 1 "worktree/remove asks the app's own server"

cd "$fixture/source"
run_pytest 1 tests/test_swe_bench.py::test_without_a_gate_an_open_session_leaves_an_idle_replica_to_the_run

cd "$fixture/src/codex-rs"
for name in large_rollout_within_service_budget a_lost_state_is_recovered_within_the_budget_and_resumed_past_a_chunk; do
    cargo test --release -p ragon-sync --test sync "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
name=update::tests::an_app_left_unrestored_says_what_to_do
cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/update.log"
expect_cargo_pass "$RUN_EVIDENCE/update.log" "$name"
finish_run
