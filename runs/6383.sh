#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: A running secondary follows its pinned primary to a new advertised address.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6383 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_accounts_secondary.py::test_secondary_recovers_when_its_pinned_primary_moves_address
finish_run
