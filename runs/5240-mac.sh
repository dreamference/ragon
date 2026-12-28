#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: Mac probe selection and evidence measurement from isolated engine fixtures.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5240 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 11 tests/test_node_gate_probes_mac.py
finish_run
