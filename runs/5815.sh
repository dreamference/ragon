#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5815 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference tests ragon-rs/vectors ragon-rs/log || exit 1
prepare_run_python || exit 1
cd "$fixture/source"
run_pytest 3 tests/test_logging_writer.py::test_failed_completion_summary_and_drop_reason_fields
finish_run
