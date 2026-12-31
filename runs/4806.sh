#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# Saving the configuration keeps values from the environment out of the file.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4806 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/config-ports.bash" || exit 1
prove_config 18 tests/test_config.py::test_save_keeps_environment_values_out_of_the_file || exit 1
finish_run
