#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
# covers: a tensorize whose container fails, cannot start or is not allowed never loads the model on the host, and says why in one plain line without raw diagnostics; an unusable file is no success; docker and the model libraries are faked.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6029 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 24 tests/test_hardware.py \
    -k 'unbounded_host_load or container_that_succeeds or raw_diagnostics or real_image_path or other_callers_still_see or no_usable_file'
finish_run
