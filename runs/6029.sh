#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
# covers: a tensorize whose container fails, cannot start or is not allowed never loads the model on the host, and says why; docker and the model libraries are faked.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6029 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 9 tests/test_hardware.py \
    -k 'unbounded_host_load or container_that_succeeds or failed_new_conversion'
finish_run
