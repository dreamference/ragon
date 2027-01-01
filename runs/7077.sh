#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
provided_python=${RUN_PYTHON:-}
start_run 7077 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_node.py::test_status_says_search_is_unknown_without_docker
finish_run
