#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# Tracker #5238. Verify container startup with a synthetic service credential.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5238 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 \
    tests/test_swe_bench.py::test_the_container_start_names_the_key_without_its_value \
    tests/test_swe_bench_extra_bench.py::test_the_extra_benchmark_container_start_names_the_key_without_its_value
finish_run
