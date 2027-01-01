#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# The cluster door tests that start a gate, in the Python that every run script builds. They must
# not reach a root helper this machine may have (#5288): its sudo is replaced by one that refuses.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6822 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
use_empty_docker || exit 1
printf '%s\n' '#!/bin/sh' 'exit 1' > "$fixture/bin/sudo"
chmod +x "$fixture/bin/sudo"
door=tests/test_cluster_door.py
run_pytest 10 \
    "$door::test_a_gate_from_before_keeps_its_old_list_or_stays" \
    "$door::test_a_gate_that_does_not_start_closed_gives_way_to_the_one_before" \
    "$door::test_a_gate_that_read_no_adapter_list_is_replaced_by_one_that_reads_none" \
    "$door::test_a_gate_with_a_list_of_its_own_is_replaced_by_one_that_reads_it" \
    "$door::test_a_port_that_stays_dead_is_not_called_open" \
    "$door::test_closing_the_model_port_restarts_the_forge_that_asked_it" \
    "$door::test_the_model_port_is_closed_only_while_the_door_answers"
finish_run
