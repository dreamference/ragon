#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# The cluster door tests that start a gate, in the Python that every run script builds, and those
# whose certificate check failed when a child process reached this machine's own root helper. The
# tests' session refuses sudo (#5288); the one put here only notes a call, which fails the run.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6822 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
use_empty_docker || exit 1
printf '%s\n' '#!/bin/sh' "printf '%s\\n' \"\$*\" >> '$fixture/sudo-calls'" 'exit 1' \
    > "$fixture/bin/sudo"
chmod +x "$fixture/bin/sudo"
door=tests/test_cluster_door.py
run_pytest 16 \
    "$door::test_a_changed_address_needs_no_change_at_the_client" \
    "$door::test_a_gate_from_before_keeps_its_old_list_or_stays" \
    "$door::test_a_gate_that_does_not_start_closed_gives_way_to_the_one_before" \
    "$door::test_a_gate_that_read_no_adapter_list_is_replaced_by_one_that_reads_none" \
    "$door::test_a_gate_with_a_list_of_its_own_is_replaced_by_one_that_reads_it" \
    "$door::test_a_port_that_stays_dead_is_not_called_open" \
    "$door::test_an_answer_ends_when_it_is_complete" \
    "$door::test_closing_the_model_port_restarts_the_forge_that_asked_it" \
    "$door::test_page_sign_in_and_models_answer_on_one_port_under_the_clusters_name" \
    "$door::test_the_door_proves_this_machine_at_its_own_name_on_the_vpn" \
    "$door::test_the_gate_at_the_door_shows_the_clusters_authority" \
    "$door::test_the_model_port_is_closed_only_while_the_door_answers" \
    tests/test_cluster_authority_child.py::test_child_cannot_reach_installed_root_helper
if [[ -s $fixture/sudo-calls ]]; then
    printf 'A test reached the sudo of this machine: %s\n' "$(cat "$fixture/sudo-calls")" >&2
    exit 1
fi
finish_run
