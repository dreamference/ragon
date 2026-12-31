#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# Tracker #85: the developer advisor page states the limits and speeds without placeholders.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 85 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 12 tests/test_docs_advisor_page.py
finish_run
