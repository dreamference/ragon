#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# #6166: the real function of the build, with only the programs it starts replaced.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6166 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$RUN_REPO"
run_pytest 2 tests/test_codex_runner.py::test_stale_code_index_is_not_reported_built
finish_run
