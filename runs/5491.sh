#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3.11,git
# covers: commits that only a terminal worktree session or a night run has are kept under a named ref before its branch goes (next start, discard from outside and inside, a second discard, both night runners), and an apply whose second read fails does not count them as applied; applied and merged sessions are still removed.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5491 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/worktree.rs" "$fixture/src/codex-rs/ragon/src/worktree.rs"
cmp "$RUN_REPO/ragon-rs/src/night_run.rs" "$fixture/src/codex-rs/ragon/src/night_run.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    worktree::tests::prune_keeps_commits_when_the_session_tree_matches_its_base
    worktree::tests::discard_keeps_the_single_commits_of_a_session_whose_folder_is_there
    worktree::tests::discard_from_inside_leaves_another_branch_where_it_is
    worktree::tests::a_second_discard_leaves_the_first_snapshot
    worktree::tests::an_apply_whose_second_read_fails_does_not_count_the_commits_as_applied
    worktree::tests::the_next_start_removes_a_session_whose_folder_is_there_and_whose_commits_were_applied
    worktree::tests::the_next_start_removes_a_session_whose_folder_is_there_and_whose_commits_were_merged
    night_run::tests::an_attempt_that_committed_itself_keeps_its_commit_under_a_ref
    night_run::tests::attempts_that_change_nothing_leave_no_branch
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
cd "$RUN_REPO"
prepare_run_python || exit 1
file=tests/test_night_shift.py
run_pytest 3 "$file::test_a_commit_the_agent_made_itself_is_kept_under_a_named_ref" \
    "$file::test_no_change_and_no_announcement_is_no_change" \
    "$file::test_an_exec_error_with_no_change_is_failed" || exit 1
finish_run
