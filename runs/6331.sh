#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6331 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q \
    tests/test_model_gate_router.py::test_silent_open_upstream_pauses_and_redials
finish_run
