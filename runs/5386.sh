#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: discard of a terminal worktree session is refused, with the folder's name, while its worktree holds a nested git repository or a submodule's work, and changes nothing; the next start keeps such a session too. The same for a folder name that is not UTF-8, a session whose folder is gone and a store without HEAD; the messages name what to move, and moving it frees the session. A checkout renamed inside the session's folder stays with its uncommitted files, and the message names the folder.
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
    discard_is_refused_while_the_folder_is_gone_and_the_git_data_has_a_submodule_commit
    discarding_a_session_whose_folder_is_gone_leaves_the_git_data_of_another
    the_next_start_keeps_a_session_whose_folder_is_gone_while_its_git_data_has_a_submodule_commit
    discard_removes_a_session_with_ordinary_files_named_like_a_repositorys_parts
    the_next_start_removes_a_session_with_ordinary_files_named_like_a_repositorys_parts
    discard_is_refused_while_a_store_without_head_and_refs_has_a_commit
    the_next_start_keeps_a_session_with_a_store_without_head_and_refs
    discard_is_refused_while_a_repository_without_head_has_a_commit
    the_next_start_keeps_a_session_with_a_repository_without_head
    the_refusal_names_the_folder_and_the_git_data_of_a_submodule_and_its_steps_free_the_session
    the_refusal_for_a_session_without_its_folder_names_the_git_data_and_its_steps_free_the_session
    the_start_notice_and_the_list_say_why_a_session_is_kept_and_how_to_free_it
    discard_from_inside_does_not_promise_to_remove_a_session_that_the_next_start_keeps
    discard_keeps_the_draft_in_a_submodule_of_a_checkout_renamed_inside_the_session_folder
    the_next_start_keeps_the_draft_in_a_submodule_of_a_checkout_renamed_inside_the_session_folder
    discard_keeps_a_checkout_renamed_inside_the_session_folder
    the_next_start_keeps_a_checkout_renamed_inside_the_session_folder
    prune_drops_a_session_whose_folder_is_gone_and_counts_only_this_repository
    a_session_worktree_is_made_applied_and_discarded
)
# The file systems of macOS have no such name.
if [[ $(uname -s) == Linux ]]; then
    tests+=(
        discard_is_refused_while_a_submodule_folder_whose_name_is_not_utf8_has_a_draft
        the_next_start_keeps_a_session_with_a_draft_in_a_submodule_folder_whose_name_is_not_utf8
    )
fi
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/worktree::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test worktree::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
