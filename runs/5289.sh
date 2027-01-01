#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5289 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, setuptools.build_meta'; then
    prepare_run_python 'setuptools>=70.1'
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_release_install.py::test_the_real_wheel_can_be_built_without_pip
finish_run
