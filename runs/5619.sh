#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: node wait goes on over the empty accounts file of an interrupted first start and still refuses a damaged one.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5619 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 4 tests/test_unpaired_node.py -k 'interrupted_empty_accounts or damaged_accounts_file'
finish_run
