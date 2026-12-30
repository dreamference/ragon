#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6232 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 tests/test_web_tools.py::test_utf8_output_survives_an_ansi_locale tests/test_web_tools.py::test_code_search_output_survives_an_ansi_locale
finish_run
