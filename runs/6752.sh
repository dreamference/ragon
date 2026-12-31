#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6752 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
run_pytest 2 \
    tests/test_node_provisioner_steps.py::test_an_advisor_node_skips_model_start_and_completes \
    tests/test_node_role_steps.py::test_an_advisor_node_gets_no_role_setup_and_still_a_report
finish_run
