#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pwsh
# The Windows tests' Assert-SetupRan, run by PowerShell after install.ps1's own lines that start the
# app's Setup: it accepts that start and refuses any other. runs/6917.ps1 is the same on Windows with
# the whole installer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6917 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
command -v pwsh >/dev/null || exit 1
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 5 \
    tests/test_install_ps1.py::test_the_windows_tests_accept_the_setup_started_as_install_ps1_starts_it \
    tests/test_install_ps1.py::test_the_windows_tests_still_refuse_another_start_of_the_setup
finish_run
