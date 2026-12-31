#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6604 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source tests/test_windows_named_results.py .github/scripts/two_account_results.py
prepare_run_python
cd "$fixture/source"
run_pytest 1 --noconftest tests/test_windows_named_results.py::test_printed_normalizes_windows_stdout
finish_run
