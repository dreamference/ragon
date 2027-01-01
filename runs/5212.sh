#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5212 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python pexpect pyte || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_egress_audit.py::test_an_interface_that_never_answers_is_stopped_and_is_not_a_pass
finish_run
