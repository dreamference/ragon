#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: one failed docker inspect during the start check keeps the healthy diffusion sidecar; a container that is gone is still reported.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5481 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 4 \
    tests/test_service_port_conflicts.py::test_failed_inspect_does_not_remove_running_sidecar \
    tests/test_service_port_conflicts.py::test_a_sidecar_is_ended_only_when_docker_says_so
finish_run
