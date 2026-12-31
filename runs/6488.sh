#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6488 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_desk_check_long_paths.py::test_previews_of_a_long_basename_are_published
finish_run
