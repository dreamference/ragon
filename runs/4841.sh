#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific kit=none tools=cargo,rustup,curl,bwrap
# The index sandbox reads what a build needs, and nothing beside it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4841 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index rust_sandbox_reads_sibling_crates_without_exposing_the_parent --test index || exit 1
prove_index index::plan::tests::linked_worktree_submodule_copy_can_read_its_git_directory --lib || exit 1
prepare_indexers || exit 1
prove_index the_sandbox_holds_against_a_hostile_build_script --test index || exit 1
finish_run
