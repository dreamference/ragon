#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4456 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    "tests/test_cli_spec.py::test_docs_do_not_call_sglang_the_default_model_engine" | tee "$RUN_EVIDENCE/regression.log"
grep -Eq '^1 passed' "$RUN_EVIDENCE/regression.log"
finish_run
