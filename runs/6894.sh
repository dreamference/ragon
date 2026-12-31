#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pwsh
# install.ps1's own ending, run by PowerShell: a desktop app that was not installed fails the install,
# for the client and the node; installed, deferred or no app does not. runs/6894.ps1 is the same on
# Windows with the whole installer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6894 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 5 \
    tests/test_install_ps1.py::test_a_desktop_app_that_was_not_installed_fails_the_install \
    tests/test_install_ps1.py::test_a_desktop_app_that_is_installed_deferred_or_absent_is_no_failure
finish_run
