#!/usr/bin/env bash
# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5123 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference scripts tests pyproject.toml ragon-rs/remote-node/tests/fixtures || exit 1
cd "$fixture/source"
run_pytest 10 \
    tests/test_advisor_chain.py::test_status_with_the_switch_on_and_nothing_set_up_names_the_chain_program \
    tests/test_advisor_real.py::test_a_mac_is_asked_for_the_start_of_a_process_whatever_the_path_holds \
    tests/test_forge_bind.py::test_forge_leaves_out_interfaces_denied_by_the_running_avahi \
    tests/test_night_cli_real.py::test_night_autofill_cli_dry_run_and_fill_on_scratch_git_repo_with_todo_and_failing_test \
    tests/test_service_port_conflicts.py::test_gmail_port_hold_matches_the_listener \
    tests/test_remote_records.py::test_the_control_planes_configuration_is_not_written_without_a_usable_secret \
    tests/test_removed_runners.py::test_the_advisor_asks_the_native_server_without_the_old_name \
    tests/test_removed_runners.py::test_admin_says_it_once_and_keeps_the_choice
finish_run
