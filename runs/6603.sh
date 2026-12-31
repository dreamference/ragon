#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6603 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/log ragon-rs/vectors
test_name=rotation_archive_rename_failure_keeps_previous_log
cargo test --manifest-path "$fixture/source/ragon-rs/log/Cargo.toml" --test behaviour \
    -j "${CARGO_BUILD_JOBS:-4}" "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/6603-rust.log"
expect_cargo_pass "$RUN_EVIDENCE/6603-rust.log" "$test_name"

prepare_run_python
cd "$RUN_REPO"
run_pytest 1 "tests/test_logging_writer.py::test_$test_name"
finish_run
