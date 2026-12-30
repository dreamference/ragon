#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
# covers: fleet.run and update.roll reach a member over TLS that takes a body only as application/json, as the Admin API does.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6255 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 2 tests/test_admin_fleet_release.py::test_a_member_that_takes_only_json_runs_the_remote_step
finish_run
