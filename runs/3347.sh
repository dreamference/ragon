#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 3347 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_site_assistant.py::test_the_pages_on_the_three_kinds_are_always_offered
finish_run
