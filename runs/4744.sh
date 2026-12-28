#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: a job whose result commit fails is reported as unsaved and keeps its files, in the Python node and in the supervisor.
# Not shown: the same on a Windows node.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4744 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 3 tests/test_node.py::test_failed_result_save_keeps_the_job_files
# The supervisor builds outside the Codex workspace.
rm ragon-rs/Cargo.toml
name=job_exec::tests::unsaved_result_survives_runner_cleanup
CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    cargo test --manifest-path ragon-rs/supervisor/Cargo.toml --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name" || exit 1
finish_run
