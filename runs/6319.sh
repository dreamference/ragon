#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6319 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy'; then
    prepare_run_python
fi
run_pytest 2 tests/test_mac_sidecars.py::test_installed_mac_speech_provisions_or_reports_missing_weights \
    tests/test_mac_sidecars.py::test_installer_main
finish_run
