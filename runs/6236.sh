#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=git,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6236 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source . || exit 1
cd "$fixture/source" || exit 1
prepare_run_python pypdfium2 pdfplumber reportlab || exit 1
run_pytest 2 tests/test_desk_env.py::test_pdftotext_bad_range_keeps_the_existing_output || exit 1
finish_run
