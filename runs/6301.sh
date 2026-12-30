#!/bin/bash
# Run script for tracker #6301: renew repairs a hooks certificate left without its key.
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6301 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_remote_hooks.py::test_renew_repairs_a_certificate_left_without_its_key
finish_run
