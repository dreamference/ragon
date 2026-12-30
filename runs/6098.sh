#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11
# A benchmark run at a node that follows another primary is refused once, before any task; every other run starts.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6098 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
suite=tests/test_swe_bench.py
run_pytest 40 \
    "$suite::test_benchmark_refuses_follower_before_starting_any_task" \
    "$suite::test_benchmark_starts_both_tasks_without_a_follower_marker" \
    "$suite::test_benchmark_starts_when_the_node_names_no_primary_to_sign_in_at" \
    "$suite::test_benchmark_starts_when_the_node_answers_too_late" \
    "$suite::test_benchmark_starts_when_the_node_answers_in_pieces_past_the_wait" \
    "$suite::test_a_replica_that_follows_another_primary_gets_no_instance" \
    "$suite::test_a_replica_takes_every_instance_when_the_configured_server_is_a_followers" \
    "$suite::test_a_benchmark_is_refused_once_when_every_server_is_a_followers" \
    "$suite::test_no_instance_starts_when_the_one_usable_replica_is_gone_after_the_wait" \
    "$suite::test_only_a_followers_run_is_admitted_before_it_takes_the_lock" \
    "$suite::test_a_followers_run_does_not_wait_while_another_run_holds_the_lock" \
    "$suite::test_a_run_recorded_during_a_followers_wait_keeps_its_shard" \
    "$suite::test_a_follower_behind_a_front_door_is_refused_without_asking_a_node" \
    "$suite::test_a_resumed_run_with_open_tasks_is_refused_on_a_follower" \
    "$suite::test_a_resumed_run_with_nothing_left_ends_as_before_on_a_follower" \
    "$suite::test_another_machines_follower_is_refused_before_a_relay_opens" \
    "$suite::test_a_resumed_run_skips_finished_instances_and_appends" \
    "$suite::test_another_machines_model_server_is_reached_through_a_relay_and_this_gate_stays_open"
finish_run
