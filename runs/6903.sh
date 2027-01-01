#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6903 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, yaml'; then
    prepare_run_python
fi
run_pytest 1 --noconftest --runxfail \
    tests/test_release_dry_run.py::test_a_hand_started_release_requests_the_sandbox_and_egress_proofs
finish_run
