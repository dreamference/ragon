#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
provided_python=${RUN_PYTHON:-}
start_run 7102 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_logging_writer.py::test_a_busy_writer_notices_a_renamed_file
finish_run
