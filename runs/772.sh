#!/usr/bin/env bash
# Tracker #772: with [features] advisor_mac_chain on, a DGX Spark with no advisor set up keeps the status, usage and
# help of its own advisor, as with the switch off. Uses a temporary home and no model. Bootstrap may use a package index.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 772 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_advisor_chain.py::test_a_dgx_spark_with_no_advisor_knows_nothing_of_three_macs
finish_run
