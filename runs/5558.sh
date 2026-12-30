#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5558 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
copy_source dreamference tests setup.py pyproject.toml
cd "$fixture/source"
run_pytest 2 tests/test_swe_bench.py::test_paused_gate_restores_the_local_open_session_blocker
finish_run
