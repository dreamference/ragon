#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6085 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q "tests/test_docs_mac_scheduled_work.py::test_scheduled_desktop_creation_discloses_standalone_mac_account_requirement"
finish_run
