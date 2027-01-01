#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=6499
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 6499 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/worktree-proof.bash"
prepare_worktree_proof
cargo test --manifest-path Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib -- --exact --include-ignored \
    worktree::tests::apply_recovers_after_patch_write_before_receipt \
    worktree::tests::a_failed_git_apply_does_not_block_the_next_apply \
    worktree::tests::the_changed_files_refusal_names_a_way_to_apply_again \
    worktree::tests::an_interrupted_apply_into_a_removed_checkout_does_not_block_others \
    worktree::tests::an_interrupted_apply_survives_git_pruning \
    worktree::tests::a_removal_waits_for_the_apply_in_progress \
    worktree::tests::in_session_discard_waits_for_apply \
    worktree::tests::discard_refuses_when_the_apply_lock_cannot_open \
    worktree::tests::discard_refuses_a_session_whose_record_disappeared \
    worktree::tests::discard_keeps_the_lock_and_checkout_when_the_record_cannot_be_removed |
    tee "$RUN_EVIDENCE/tests.log"
grep -q '10 passed; 0 failed' "$RUN_EVIDENCE/tests.log"
finish_run
