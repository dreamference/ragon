#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6184 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 4 tests/test_swe_bench_text.py::test_fetch_refuses_a_dirty_or_foreign_tree
finish_run
