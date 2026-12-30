#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
# covers: the gate's counts per API key survive a usage file that cannot be read for a moment; new requests count once.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6052 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 4 tests/test_model_gate_key_usage.py
finish_run
