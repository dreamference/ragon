#!/usr/bin/env bash
# Tracker #5388. A Codex build and a crate build leave out the settings of the upstream tests that the shell has.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11

set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5388 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1

cd "$RUN_REPO"
run_pytest 2 tests/test_codex_branded_builder.py -k leaves_out_the_test_settings || exit 1
finish_run
