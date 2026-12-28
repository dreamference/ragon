#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none tools=git,python3.11
# Exercises twelve AMD evidence probes with passing and failing measurements and the evidence recorder.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5240 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
run_pytest 25 tests/test_node_gate_probes_amd.py
finish_run
