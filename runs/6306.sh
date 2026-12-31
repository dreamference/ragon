#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: a changing fleet.run succeeds on the primary itself, inline and as a queued job.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6306 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_fleet.py::test_changing_fleet_run_succeeds_on_primary_inline_and_as_queued_job
)
# The test runs twice: inline and as a queued job.
run_pytest 2 "${tests[@]}" || exit 1
finish_run
