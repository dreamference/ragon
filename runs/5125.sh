#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5125 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
run_pytest 4 tests/test_site_assistant.py::test_a_yes_without_brackets_shows_the_checked_passage
finish_run
