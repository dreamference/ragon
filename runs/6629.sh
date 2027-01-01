#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6629 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
run_pytest 2 tests/test_draft_answers.py::test_execution_case_requires_a_sandbox \
    tests/test_draft_answers.py::test_scorer_asks_the_judges_without_a_sandbox
finish_run
