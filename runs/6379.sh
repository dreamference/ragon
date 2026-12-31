#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11,ssh-keygen
# covers: A root ticket leaves room for a node's clock, and a refused helper is not reported.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6379 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_admin_root.py::test_root_ticket_accepted_when_helper_clock_lags_signer \
    tests/test_move_primary.py::test_a_helper_that_refused_the_new_key_is_not_reported_as_not_rolled_back
finish_run
