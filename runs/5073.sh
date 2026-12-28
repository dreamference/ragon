#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5073 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_install_mac_node.py::test_untested_chip_needs_consent_before_install \
    tests/test_install_mac_node.py::test_untested_chip_notice_in_fit_and_plan \
    tests/test_install_mac_node.py::test_untested_chip_one_terminal_confirmation \
    tests/test_install_mac_node.py::test_tested_mac_has_no_untested_chip_notice \
    tests/test_install_mac_node.py::test_the_mode_reaches_the_service_through_sudo \
    tests/test_admin_x15_results_1.py::test_local_chip_notice_in_node_status_and_admin_report
finish_run
