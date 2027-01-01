#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
provided_python=${RUN_PYTHON:-}
start_run 7210 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_conftest_guards.py::test_home_fixture_relocates_paths_under_a_symlink
finish_run
