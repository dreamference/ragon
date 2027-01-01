#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7071 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q -p no:cacheprovider \
    tests/test_advisor_command.py::test_an_unknown_option_of_the_advisor_is_elsewhere_refused_as_it_was |
    tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^2 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
