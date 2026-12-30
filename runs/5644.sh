#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5644 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_install_node_ps1.py::test_first_pairing_receipt_names_primary_admin_command
finish_run
