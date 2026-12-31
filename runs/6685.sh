#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git,python3
# covers: a discard repeated after the branch could not be deleted keeps the first snapshot under a ref.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6685 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
check() {
    local crate=$1 target=$2 name=$3 log=$RUN_EVIDENCE/${3##*::}.log
    # By its manifest: the scheduler's crate is a workspace of its own.
    (cd "$fixture/src/codex-rs" &&
        cargo test --manifest-path "$crate/Cargo.toml" $target -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact) > "$log" 2>&1
    expect_cargo_pass "$log" "$name"
}
check ragon/automations-sched '--test api' a_second_discard_after_a_failed_branch_delete_keeps_the_first_snapshot
check ragon/automations-sched '--test api' a_second_discard_keeps_the_first_snapshot_and_a_newer_branch_tip
finish_run
