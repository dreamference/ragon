#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5651 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 5 \
    tests/test_install_mac_node.py::test_mac_check_suppresses_fit_warning_on_unsupported_48gb_chips \
    tests/test_install_mac_node.py::test_a_48_gb_mac_is_admitted_with_the_fit_checks_warning
finish_run
