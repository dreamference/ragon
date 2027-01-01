#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
source "$RUN_REPO/runs/common.bash"
start_run 5277 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 -o xfail_strict=true --runxfail \
    tests/test_swe_bench.py::test_eval_records_a_test_timeout_without_retrying_or_counting_it
finish_run
