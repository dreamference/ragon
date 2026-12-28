#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,bwrap
# A night task from another machine, started in the real bubblewrap sandbox with a made-up key. Where bubblewrap cannot
# run, this fails rather than skips. No other system has this sandbox. It needs no model, node or systemd unit.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5226 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
export RAGON_REQUIRE_BWRAP=1
file=tests/test_night_shift_sandbox_start.py
run_pytest 8 "$file::test_the_command_line_of_a_remote_task" \
    "$file::test_the_sandbox_command_takes_a_key_only_with_a_descriptor" \
    "$file::test_a_remote_task_in_the_real_sandbox" \
    "$file::test_a_key_larger_than_a_pipe" \
    "$file::test_a_key_that_cannot_be_handed_over_leaves_nothing_open" \
    "$file::test_a_python_without_memory_files_refuses_the_key" \
    tests/test_night_shift_remote_gate_authority.py::test_a_remote_task_sandbox_carries_a_key_the_enforcing_gate_accepts
finish_run
