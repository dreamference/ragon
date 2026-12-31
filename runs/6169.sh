#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# #6169: the real function of the build, with only the programs it starts replaced.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6169 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_codex_branded_builder.py::test_cargo_is_resolved_on_the_build_environments_path
finish_run
