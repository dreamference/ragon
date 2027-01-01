#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git,python3
# covers: a terminal worktree session is applied and discarded after its repository was moved and repaired, its commits are kept, and a missing source leaves a recovery record and a way out.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6676 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
    diff -r "$RUN_REPO/ragon-rs/src" "$workspace/ragon/src"
else
    export_codex
    workspace=$fixture/src/codex-rs
fi
check() {
    local crate=$1 target=$2 name=$3 log=$RUN_EVIDENCE/${3##*::}.log
    (cd "$workspace" &&
        cargo test --release --manifest-path "$crate/Cargo.toml" $target -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact) > "$log" 2>&1
    expect_cargo_pass "$log" "$name"
}
check ragon --lib worktree::tests::a_session_of_a_moved_repository_can_be_applied_or_discarded
check ragon --lib worktree::tests::a_discard_after_the_repository_moved_keeps_the_commits_of_the_session
check ragon --lib worktree::tests::a_missing_source_and_checkout_keep_the_session_record
check ragon --lib worktree::tests::a_session_of_a_deleted_repository_goes_with_the_folder_the_refusal_names
check ragon --lib worktree::tests::a_session_of_a_deleted_repository_and_checkout_goes_with_the_folder_the_refusal_names
finish_run
