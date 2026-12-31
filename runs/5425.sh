#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5425 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 2 --runxfail tests/test_remote_conform_t11.py::test_t11_primary_serves_the_global_plugin_catalogue
finish_run
