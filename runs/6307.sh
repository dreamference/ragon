#!/bin/bash
# Run script for tracker #6307: a fresh connection resumes a secondary's thread by its ID.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# Real gates and router with stand-in app servers on loopback: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6307 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 "tests/test_model_gate_router_wiring.py::test_fresh_connection_resumes_secondary_thread_without_listing"
finish_run
