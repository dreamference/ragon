#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=python3
# covers: a tensorize that is interrupted or signalled removes its container and its own partial file, and says when it cannot; docker is faked.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6348 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 11 tests/test_hardware.py \
    -k 'interrupted_serialization or stop_signal or own_staging_file or dead_serialization or container_removal or new_serializer or failed_container_leaves or serialization_that_fails_midway'
finish_run
