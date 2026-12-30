#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared tools=python3.11
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6385 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
cd "$fixture/source"
if ! "$RUN_PYTHON" -c 'import pytest, yaml, requests, argon2, cryptography, numpy, rich, toml, tzlocal, PIL, bs4, safetensors'; then
    prepare_run_python tzlocal Pillow beautifulsoup4 safetensors
fi
run_pytest 4 \
    tests/test_admin_forced_power.py::test_local_rollback_refuses_stale_backup_after_external_update \
    tests/test_admin_forced_power.py::test_local_rollback_can_only_be_used_once
finish_run
