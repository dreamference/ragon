#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11,ssh-keygen,curl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7292 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source tests dreamference contracts install.sh install.ps1 pyproject.toml setup.py
if [[ -z ${RUN_PYTHON:-} ]] || ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich'; then
    prepare_run_python
fi
cd "$fixture/source"
run_pytest 12 tests/test_install_sh.py \
    tests/test_release_install.py::test_admin_names_only_a_verified_public_release
finish_run
