#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: an accounts import skips an account that was renamed or removed since the export, keeps it as it is and adds the others.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5808 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_accounts_store.py -k test_import_skips_renamed_or_removed_stable_id_and_continues
finish_run
