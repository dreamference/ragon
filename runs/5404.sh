#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,cargo,git
# covers: a night, an automation discard, a chat checkout, a node job and an adapter attempt each remove their own
# worktree only; one whose folder is elsewhere keeps its commits.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5404 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python 'tokenizers<0.24'
(cd "$RUN_REPO" && "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_node.py::test_removing_a_jobs_worktree_keeps_the_git_data_of_a_moved_one \
    tests/test_adapter_train_generate.py::test_adapter_train_generate_removes_only_its_own_worktree) \
    2>&1 | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^5 passed' "$RUN_EVIDENCE/pytest.log"
export_codex
check() {
    local crate=$1 target=$2 name=$3 log=$RUN_EVIDENCE/${1##*/}.log
    # By its manifest: the scheduler's crate is a workspace of its own.
    (cd "$fixture/src/codex-rs" &&
        cargo test --manifest-path "$crate/Cargo.toml" $target -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact) > "$log" 2>&1
    expect_cargo_pass "$log" "$name"
}
check ragon/supervisor '--test job_plumbing' removing_a_jobs_tree_keeps_the_git_data_of_a_moved_worktree
check ragon/automations-sched '--test api' discard_keeps_the_git_data_of_a_moved_worktree
check ragon/web --lib chat_repos::tests::a_moved_checkout_keeps_its_git_data
check ragon --lib night_run::tests::a_night_keeps_the_git_data_of_a_moved_worktree
check ragon/automations-sched --lib host::tests::git_gets_a_canonical_windows_path_without_the_verbatim_prefix
check ragon/automations-sched '--test api' discard_removes_a_locked_entry_whose_folder_is_gone
check ragon/automations-sched '--test api' a_discard_that_could_not_remove_the_entry_can_be_tried_again
check ragon/web --lib chat_repos::tests::a_checkout_under_a_linked_folder_is_made_again_without_its_parent
check ragon --lib worktree::tests::removing_a_session_with_a_broken_checkout_drops_its_entry_and_branch
finish_run
