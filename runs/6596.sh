#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=bash,git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6596 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
log="$RUN_EVIDENCE/6596-pytest.log"
"$RUN_PYTHON" -m pytest -q tests/test_run_codex_export.py 2>&1 | tee "$log"
grep -Eq '^(=+ )?1 passed in ' "$log"
finish_run
