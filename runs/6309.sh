#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: fleet.run waits for a member's accepted operation and reports its failure.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6309 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_fleet.py::test_member_202_operation_is_polled_and_failed_job_is_not_reported_done
)
run_pytest "${#tests[@]}" "${tests[@]}" || exit 1
finish_run
