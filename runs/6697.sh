#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6697 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_diffusion_server_manager_decisions.py::test_server_remove_reports_the_diffusion_container_outcome \
    | tee "$RUN_EVIDENCE/tests.log"
run_done=1
