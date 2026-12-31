#!/usr/bin/env bash
# Tracker #6329: `ragon-admin matrix remove --yes` keeps the accounts and the state files, and says so, when Docker
# does not remove them. A scripted Docker and tuwunel; no container, account or network.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6329 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 tests/test_matrix_homeserver.py -k 'volume_rm_fails or stop_says_stopped'
finish_run
