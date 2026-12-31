#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6228 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 1 tests/test_embedding_calculator.py::test_load_failure_warns_once_and_does_not_retry
finish_run
