#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: a job whose result was not committed (a failed commit, a test that cannot start or is stopped, an interrupt) is reported as unsaved and keeps its files, in the Python node and in the supervisor.
# Not shown: the same on a Windows node.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4744 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 6 tests/test_node.py::test_failed_result_save_keeps_the_job_files \
    tests/test_node.py::test_an_interrupt_after_the_command_keeps_the_job_files \
    tests/test_node.py::test_a_job_whose_unit_was_ended_keeps_its_files
# The supervisor builds outside the Codex workspace.
rm ragon-rs/Cargo.toml
for name in job_exec::tests::unsaved_result_survives_runner_cleanup \
    job_exec::tests::a_test_script_that_cannot_be_written_keeps_the_result \
    job_exec::tests::a_stopped_test_keeps_the_result \
    job_runner::tests::a_job_orphaned_before_its_commit_says_where_its_files_are \
    job_runner::tests::only_a_finished_job_is_listed_as_unsaved \
    job_runner::tests::a_killed_job_keeps_an_unsaved_tree_unless_it_was_cancelled; do
    log="$RUN_EVIDENCE/cargo-${name##*::}.log"
    CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
        cargo test --manifest-path ragon-rs/supervisor/Cargo.toml --lib "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
