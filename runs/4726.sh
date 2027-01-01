#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4726 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tzlocal>=5.0'
cd "$RUN_REPO"
run_pytest 1 tests/test_accounts_migrate.py::test_primary_self_and_pin
finish_run
