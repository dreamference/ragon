#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail

fail() { exit 1; }
[[ -n ${RUN_REPO:-} ]] || fail
source "$RUN_REPO/runs/common.bash" || fail
start_run 4091 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || fail

use_empty_docker || fail
prepare_run_python || fail
cd "$RUN_REPO" || fail
run_pytest 2 tests/test_advisor_serve_only.py::test_a_stop_leaves_the_guard_of_a_server_that_another_command_starts
finish_run
