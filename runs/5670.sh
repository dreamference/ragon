#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5670 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
copy_source .
cd "$fixture/source"
run_pytest 1 tests/test_docs_automations.py::test_windows_desktop_automation_instructions_link_to_windows_setup
finish_run
