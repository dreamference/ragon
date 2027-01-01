#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3
# covers: Admin's restart of the bridges skips a chat service that was never set up and names Signal's refresh wherever Signal is installed, also when it is stopped or on a secondary; systemctl is a stand-in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6966 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 10 tests/test_admin_update_power_errors.py -k 'restarting_the_bridges'
finish_run
