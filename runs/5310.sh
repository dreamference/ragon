#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# Tracker #5310: an indexed run fails when it cannot index any pending instance.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5310 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 \
    tests/test_swe_bench.py::test_an_instance_whose_index_cannot_be_built_is_left_out_after_retries \
    tests/test_swe_bench.py::test_a_missing_universal_index_builder_fails_without_retries
finish_run
