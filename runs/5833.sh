#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: node user add without a terminal and without input at the first or the second password prompt says what to do and makes no account.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5833 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_accounts_admin.py -k test_add_eof_leaves_account_store_untouched
finish_run
