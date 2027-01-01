#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 3784 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 3 \
    tests/test_conftest_guards.py::test_windows_bare_bash_mapping_only_applies_to_test_callers \
    tests/test_conftest_guards.py::test_windows_bare_bash_of_a_repository_script_is_git_bash \
    tests/test_conftest_guards.py::test_windows_bare_bash_of_a_test_is_git_bash_through_asyncio
finish_run
