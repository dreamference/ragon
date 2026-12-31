#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6619 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_release_install.py::test_a_dmg_that_does_not_mount_leaves_the_terminal_agent_installed \
    tests/test_release_install.py::test_a_deb_that_will_not_unpack_leaves_the_client_installed_and_the_step_failed \
    tests/test_release_install.py::test_client_app_swap_failure_reports_error_and_exits_nonzero
finish_run
