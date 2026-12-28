#!/bin/bash
# Run script for tracker #5179: a command logs to its file whatever started it, and the tests of that log
# do not depend on the environment, on the writer's thread or on an earlier test.
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5179 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
# What the hosted runner's service leaves in the environment of its jobs.
export JOURNAL_STREAM=8:17978
advisor=tests/test_advisor_command.py
log=tests/test_setup_logging.py
run_pytest 26 "$advisor::test_without_the_switch_every_other_run_of_the_console_entry_is_logged" \
    "$advisor::test_the_logged_run_does_not_depend_on_what_started_the_tests_or_ran_before" \
    "$log::test_a_command_with_the_journal_variable_of_another_process_logs_to_its_file" \
    "$log::test_without_a_standard_error_there_is_no_journal" \
    "$log::test_choose_sink_selects_journald_stderr_docker_or_file"
finish_run
