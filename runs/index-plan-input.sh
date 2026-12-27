#!/bin/bash
# Run script: what the code index takes from a repository's own files (ragon-code-rs/tests/stored_input.rs).
# est_minutes=4
# The tests drive the built ragon-code in throwaway repositories, with stand-ins for systemd and the
# indexer: no model, no network, nothing of this machine is indexed. Index runs exist on Linux only.
#   bash runs/index-plan-input.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u
cd "$(dirname "$0")/../ragon-code-rs" || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$(cargo test --locked --test stored_input 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 40
# By name, so a test that is gone or renamed cannot pass unnoticed.
tests=(a_stored_commit_is_used_only_as_a_full_id the_index_files_load_with_full_commit_ids_or_none
    a_stored_path_outside_the_working_tree_is_left_out a_diff_takes_its_commit_as_a_revision)
[ "$platform" = linux ] && tests+=(runs::a_background_run_is_the_one_its_parent_planned
    runs::supervise_reads_no_plan_file runs::a_run_that_writes_elsewhere_gets_no_scope
    runs::supervise_starts_only_a_run_that_writes_scratch_and_the_graph_store)
for name in "${tests[@]}"; do
    case "$log" in *"test $name ... ok"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
echo "RUN-RESULT issue=index-plan-input result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
