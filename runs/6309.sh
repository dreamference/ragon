#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
# covers: fleet.run waits for a member's accepted operation and reports its failure.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6309 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_fleet.py::test_member_202_operation_is_polled_and_failed_job_is_not_reported_done
)
"$RUN_PYTHON" -m pytest -q -rs -p no:cacheprovider "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
if grep -Eq '[0-9]+ (skipped|xfailed|deselected)' "$RUN_EVIDENCE/tests.log"; then exit 1; fi
finish_run
