#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
# covers: the advisor quality rig reads an exited process without raising.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5599 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 2 tests/test_advisor_quality_spark.py::test_an_exited_process_is_no_process_of_the_rig \
    'tests/test_advisor_quality_spark.py::test_a_holder_killed_while_the_server_stops_or_starts[worker-start]'
finish_run
