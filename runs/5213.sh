#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5213 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 2 \
    tests/test_desk_env.py::test_desk_fixture_allows_slow_startup \
    tests/test_desk_env.py::test_installer_does_not_read_working_directory_user_site_or_pythonpath
finish_run
