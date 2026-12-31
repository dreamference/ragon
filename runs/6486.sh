#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6486 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 tests/test_desk_check_long_paths.py::test_an_existing_pdf_at_a_long_ordinary_path_is_opened \
    tests/test_desk_check_long_paths.py::test_a_path_is_long_by_what_windows_counts
finish_run
