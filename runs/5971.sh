#!/usr/bin/env bash
# Tracker #5971
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5971 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_forge.py::test_retry_recovers_an_owner_created_before_its_password_was_kept
finish_run
