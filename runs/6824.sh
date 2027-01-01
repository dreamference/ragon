#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.13
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6824 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
export RUN_PYTHON=python3.13
prepare_run_python
run_pytest 1 tests/test_codex_branded_builder.py::test_the_snapshot_scan_reads_long_windows_paths
finish_run
