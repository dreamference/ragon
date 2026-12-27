#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: the pages with prices, platforms and speed figures are offered to the site assistant for every question.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 3347 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
export PYTHONDONTWRITEBYTECODE=1
run_pytest 1 tests/test_site_assistant.py::test_the_pages_on_the_three_kinds_are_always_offered || exit 1
finish_run
