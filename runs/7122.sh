#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
export RUN_PYTHON=$(command -v python3.11)
provided_python=${RUN_PYTHON:-}
start_run 7122 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_as_team_syntax.py::test_as_team_compiles
finish_run
