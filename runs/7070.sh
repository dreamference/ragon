#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7070 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q -p no:cacheprovider \
    tests/test_site_assistant.py::test_the_panel_hears_from_every_call_and_one_limit_covers_all |
    tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^1 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
