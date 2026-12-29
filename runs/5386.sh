#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: discard of a terminal worktree session is refused, with the folder's name, while its worktree holds a nested git repository or a submodule's work, and changes nothing; the next start keeps such a session too.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5386 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/worktree.rs" "$fixture/src/codex-rs/ragon/src/worktree.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    discard_is_refused_while_a_nested_repository_has_a_commit
    discard_is_refused_while_a_nested_repository_in_an_ignored_folder_has_a_commit
    discard_is_refused_while_a_nested_repository_has_only_an_uncommitted_file
    discard_is_refused_while_a_nested_repository_in_an_ignored_folder_has_only_an_uncommitted_file
    discard_is_refused_while_a_submodule_has_a_commit_of_its_own
    discard_is_refused_while_only_the_git_data_of_a_submodule_has_its_commit
    the_next_start_keeps_a_session_with_a_nested_repository_in_an_ignored_folder
    the_next_start_keeps_a_session_with_an_uncommitted_file_in_a_submodule
    discard_still_removes_a_session_whose_submodule_was_never_checked_out
    a_session_worktree_is_made_applied_and_discarded
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/worktree::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test worktree::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
