#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4696 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q --runxfail \
    tests/test_gate_api_services.py::test_three_speech_requests_do_not_overload_the_speech_service
finish_run
