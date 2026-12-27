#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4822 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q tests/test_openhands_runner.py::test_local_container_authenticates_over_verified_tls
finish_run
