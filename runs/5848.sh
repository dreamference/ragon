#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5848 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference tests ragon-rs/vectors ragon-rs/log || exit 1
prepare_run_python || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_logging_writer.py::test_rotation_write_failure_preserves_retained_archives
name=rotation_write_failure_preserves_retained_archives
CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 \
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-rs/log/Cargo.toml --test behaviour "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/rust.log"
expect_cargo_pass "$RUN_EVIDENCE/rust.log" "$name"
finish_run
