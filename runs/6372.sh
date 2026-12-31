#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6372 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy'; then
    prepare_run_python
fi
run_pytest 8 tests/test_server_start_ready.py::test_stop_during_default_load_suppresses_fallback \
    tests/test_engine_fallback.py::test_fallback_rechecks_the_failed_launch_before_replacing_it
finish_run
