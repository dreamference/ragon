#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: the next start keeps a terminal worktree session whose folder was deleted or moved while it has commits that no other branch has, and says how to go on; discard keeps them under refs/ragon/snapshots first and removes nothing when it cannot; without such commits, or when they were applied or merged, the session is still removed.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5403 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/worktree.rs" "$fixture/src/codex-rs/ragon/src/worktree.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    the_next_start_keeps_the_commits_of_a_session_whose_folder_was_deleted
    the_next_start_keeps_the_commits_of_a_session_whose_folder_was_moved
    discard_keeps_the_commits_of_a_session_whose_folder_is_gone_and_says_where
    a_discard_that_cannot_keep_the_commits_of_a_session_without_its_folder_removes_nothing
    a_discard_without_the_folder_leaves_an_earlier_snapshot_of_the_session
    a_commit_outside_the_branch_of_a_session_whose_folder_is_gone_is_kept_too
    commits_after_the_last_apply_keep_a_session_whose_folder_is_gone
    commits_that_undo_each_other_keep_a_session_whose_folder_is_gone
    commits_that_undo_each_other_after_the_last_apply_keep_a_session_whose_folder_is_gone
    an_apply_with_nothing_new_does_not_count_the_commits_of_a_session_as_applied
    a_first_apply_with_nothing_new_does_not_count_the_commits_of_a_session_as_applied
    a_record_without_the_applied_commit_keeps_a_session_whose_folder_is_gone
    a_stash_does_not_stand_in_for_the_branch_of_a_session_whose_folder_is_gone
    the_list_says_that_a_session_whose_folder_is_gone_has_commits
    the_next_start_removes_a_session_whose_folder_is_gone_and_whose_commits_were_applied
    the_next_start_removes_a_session_whose_folder_is_gone_and_whose_commits_were_merged
    the_next_start_removes_a_session_whose_folder_is_gone_and_that_has_only_its_base
    prune_drops_a_session_whose_folder_is_gone_and_counts_only_this_repository
    the_next_start_keeps_a_session_whose_folder_is_gone_while_its_git_data_has_a_submodule_commit
    discarding_a_session_whose_folder_is_gone_leaves_the_git_data_of_another
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/worktree::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test worktree::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
