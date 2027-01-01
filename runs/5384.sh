#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5384 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 2 tests/test_model_registry_export.py::test_the_fixture_is_the_export \
    tests/test_model_registry_export.py::test_the_export_includes_the_spark_launch_override
finish_run
