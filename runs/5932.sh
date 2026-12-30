#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,ssh-keygen
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5932 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 4 \
    tests/test_release_install.py::test_a_failed_app_retry_restores_the_only_copy \
    tests/test_install_mac_node.py::test_a_failed_adoption_keeps_the_model \
    tests/test_install_mac_node.py::test_a_failed_engine_retry_restores_the_only_copy
finish_run
