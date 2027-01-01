#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6854 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
# The test reads paths and writes nothing, so a run without the fix leaves the real home alone.
run_pytest 1 tests/test_conftest_guards.py::test_a_path_taken_from_the_product_by_name_lies_in_the_tests_home
finish_run
