#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7003 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_linux_update_services.py::test_node_install_names_only_account_web_units_on_the_old_program
finish_run
