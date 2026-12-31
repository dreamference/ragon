#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git,python3
# covers: a finished worktree session is not held by another process that has its pid.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6678 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
check() {
    local crate=$1 target=$2 name=$3 log=$RUN_EVIDENCE/${3##*::}.log
    # By its manifest: the scheduler's crate is a workspace of its own.
    (cd "$fixture/src/codex-rs" &&
        cargo test --manifest-path "$crate/Cargo.toml" $target -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact) > "$log" 2>&1
    expect_cargo_pass "$log" "$name"
}
check ragon --lib worktree::tests::a_finished_session_whose_pid_belongs_to_another_process_is_not_running
check ragon --lib worktree::tests::a_marker_whose_pid_belongs_to_another_process_does_not_count
check ragon --lib worktree::tests::a_marker_left_by_an_earlier_process_with_this_pid_is_written_again
finish_run
