#!/bin/bash
# Run script for tracker #6305: web public remove cleans the box after a setup that failed on it.
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6305 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_remote_public_setup.py::test_remove_after_a_failed_setup_cleans_the_box
finish_run
