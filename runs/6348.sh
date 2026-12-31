#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=python3
# covers: a tensorize that is interrupted or signalled removes its container and partial file; docker is faked.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6348 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 3 tests/test_hardware.py -k 'interrupted_serialization or stop_signal'
finish_run
