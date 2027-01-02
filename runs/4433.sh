#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4433 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_ask_conformance.py::test_ambiguous_dashboard_row_starts_a_fresh_ask_session \
    | tee "$RUN_EVIDENCE/fixture.log"
grep -Eq '^1 passed([ ,]|$)' "$RUN_EVIDENCE/fixture.log"
node --test scripts/ask_conformance_drive.test.mjs | tee "$RUN_EVIDENCE/driver.log"
finish_run
