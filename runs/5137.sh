#!/bin/bash
# Run script for tracker #5137: the hosted engine gate builds ragon-serve without proxygen, so its port test runs.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# The gate's own script over stand-ins for the downloads and build tools. The real build is the job engine-ctest.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5137 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_engine_host_ctest.py
run_pytest 5 "$file::test_the_gate_builds_the_server_without_proxygen" \
    "$file::test_the_test_of_all_check_programs_gets_them_built" \
    "$file::test_the_gate_runs_the_engines_host_class_and_nothing_unclassified"
finish_run
