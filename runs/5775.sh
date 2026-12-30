#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: ragon exec waits for a FrontDoor seat, then still stops for a silent engine.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5775 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_kit
RAGON_BIN=$(linux_launcher)
export RAGON_BIN RAGON_RELEASE_GATE=1
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_node_silence.py::test_confirmed_door_queue_does_not_trigger_silence
finish_run
