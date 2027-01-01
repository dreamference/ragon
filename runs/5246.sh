#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,windows scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5246 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
run_pytest 2 tests/test_voice_gpu_driver.py::test_voice_fixture_compiles_with_windows_minmax \
    'tests/test_voice_gpu_driver.py::test_a_clean_driver_keeps_vulkan[32.0.32015.10000]'
finish_run
