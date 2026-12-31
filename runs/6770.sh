#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6770 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
run_pytest 2 \
    tests/test_node_provisioner_steps.py::test_an_immediate_node_start_failure_does_not_wait_for_timeout \
    tests/test_node_provisioner_steps.py::test_a_refused_restart_of_a_server_that_still_answers_is_verified
finish_run
