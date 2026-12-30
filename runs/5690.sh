#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5690 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q "tests/test_docs_first_steps.py::test_windows_client_first_launch_parses_in_powershell_51"
finish_run
