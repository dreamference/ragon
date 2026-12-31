#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: Emergency promote stops at a newer backup that does not open and names it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6294 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_node_emergency.py::test_promote_does_not_silently_skip_an_unreadable_newer_backup
finish_run
