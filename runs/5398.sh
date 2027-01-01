#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,windows scope=shared kit=none tools=bash,curl,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5398 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q tests/test_browser_soak_download.py 2>&1 | tee "$RUN_EVIDENCE/5398.log"
grep -q '1 passed' "$RUN_EVIDENCE/5398.log"
finish_run
