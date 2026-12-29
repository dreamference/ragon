#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,bwrap,cargo
# covers: process 1 of a node job, of a task from another machine, of an index run and of a document
# worker, each in a real sandbox. The variable the tests set is made up.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5227 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
# Without a working sandbox the tests fail instead of being skipped.
export RAGON_REQUIRE_BWRAP=1
run_pytest 2 \
    tests/test_node_job_unit_and_airgap.py::test_process_one_of_a_job_has_no_variables_of_its_starter \
    tests/test_node_job_unit_and_airgap.py::test_process_one_of_a_task_from_another_machine_has_no_variables_of_its_starter
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
for crate in ragon-code-rs:index::sandbox ragon-docs-rs:sandbox; do
    folder=${crate%%:*}
    name=${crate#*:}::tests::process_one_has_no_variables_of_the_starter
    cargo test --manifest-path "$folder/Cargo.toml" --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$folder.log"
    expect_cargo_pass "$RUN_EVIDENCE/$folder.log" "$name" || exit 1
done
finish_run
