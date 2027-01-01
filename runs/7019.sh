#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# Tracker #7019: the Ask harness limit test passes with a command that prints late, as on a busy machine.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7019 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, PIL' >/dev/null 2>&1; then
    prepare_run_python pillow
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 1 tests/test_ask_evals.py::test_the_harness_cuts_a_silent_turn_and_one_past_its_limit
finish_run
