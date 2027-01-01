#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6200 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]] || exit 1
mkdir "$fixture/home"
export HOME="$fixture/home" PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 1 -o addopts= \
    'tests/test_host_setup_transaction.py::test_setup_recovers_unwritten_dropin_only_after_a_reboot[reboot-0]'
finish_run
