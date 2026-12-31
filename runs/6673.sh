#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6673 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 2 \
    tests/test_forge_backup_target.py::test_an_unmounted_or_replaced_backup_folder_is_refused
finish_run
