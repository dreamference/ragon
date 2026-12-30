#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail
cd "${RUN_REPO:-$(dirname "$0")/..}"
source runs/common.bash
start_run 6225 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
run_pytest 1 tests/test_context_engine_index.py::test_an_interrupted_rebuild_keeps_the_previous_full_text_rows
finish_run
