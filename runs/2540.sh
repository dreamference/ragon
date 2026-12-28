#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 2540 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit || exit 1

export RAGON_TEST_BINARY
RAGON_TEST_BINARY=$(linux_launcher)
copy_source contracts dreamference scripts tests install.sh
prepare_run_python || exit 1
cd "$fixture/source"
suite=tests/test_node_uninstall.py
run_pytest 5 \
    "$suite::test_node_uninstall_keeps_a_folder_of_others_that_the_variable_names" \
    "$suite::test_node_uninstall_keeps_what_others_put_in_the_venv" \
    "$suite::test_node_uninstall_does_not_enter_a_mount_point" \
    "$suite::test_node_uninstall_with_a_failed_step_can_be_run_again"
finish_run
