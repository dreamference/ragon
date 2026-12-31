#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6344 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source .
cd "$fixture/source"
prepare_run_python
run_pytest 1 tests/test_google_workspace_reader.py::test_drive_search_omits_orderby_with_fulltext_query
finish_run
