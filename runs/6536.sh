#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail
cd "${RUN_REPO:-$(dirname "$0")/..}"
source runs/common.bash
start_run 6536 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
run_pytest 2 tests/test_code_index.py::test_code_setup_refuses_non_linux
finish_run
