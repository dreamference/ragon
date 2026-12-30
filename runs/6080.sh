#!/bin/bash
# Run script for tracker #6080: `server start --no-diffusion` leaves the diffusion service off that an Advisor setup stopped.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6080 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
serve=tests/test_advisor_serve_only.py
run_pytest 7 "$serve::test_server_start_recovery_honors_no_diffusion" \
    "$serve::test_the_diffusion_service_a_start_leaves_off_stays_on_record_for_the_next" \
    "$serve::test_a_start_without_diffusion_completes_a_stop_that_was_cut_off" \
    "$serve::test_a_start_without_diffusion_keeps_a_stop_that_does_not_end_on_record" \
    "$serve::test_a_start_without_diffusion_leaves_a_container_that_is_not_on_record_alone"
finish_run
