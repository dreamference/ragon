#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4822 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q tests/test_openhands_runner.py
if [[ ${RUN_OPENHANDS_NATIVE:-0} == 1 ]]; then
    "${RUN_PYTHON:-python3}" tests/integration/openhands_keyless.py
fi
finish_run
