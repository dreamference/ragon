#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific:windows kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6461 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 5 \
    tests/test_desk_bundle_build.py::test_the_windows_bundle_ships_the_visual_cpp_runtime_beside_its_addons \
    tests/test_desk_bundle_build.py::test_a_real_windows_build_takes_the_runtime_from_the_named_folder \
    tests/test_desk_bundle_build.py::test_a_runtime_file_that_is_not_the_recorded_one_is_refused \
    tests/test_windows_crt.py::test_the_desk_bundle_check_step_refuses_an_addon_without_its_runtime
finish_run
