#!/bin/bash
# Run script for tracker #6277: an absent model is not reported complete.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6277 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 2 "tests/test_fleet_provision.py::test_a_model_this_machine_lacks_is_not_reported_complete" \
    "tests/test_fleet_provision.py::test_hf_mode_downloads_a_model_this_machine_lacks_and_says_it_was_not_compared"
finish_run
