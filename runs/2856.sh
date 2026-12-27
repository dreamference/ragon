#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: a Telugu hardware quote in an answer of the site assistant is matched to the page it comes from.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2856 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
export PYTHONDONTWRITEBYTECODE=1
run_pytest 4 tests/test_site_assistant.py::test_telugu_hardware_quote || exit 1
finish_run
