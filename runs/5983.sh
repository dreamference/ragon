#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,mac scope=shared tools=python3.11,pytest,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5983 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q \
    tests/test_node_monitor_status.py::test_monitor_status_fails_closed_without_descriptor_traversal \
    tests/test_node_monitor_status.py::test_the_health_pull_knows_both_refusals_by_the_words_the_nodes_print
mkdir "$fixture/source"
tar -cf - --exclude=target -C ragon-rs . |
    tar -xf - -C "$fixture/source"
# Not with --exclude: the tar of a Mac would drop the manifest of every crate.
rm -- "$fixture/source/Cargo.toml"
for name in health_pull::tests::a_refusal_that_arrives_as_exit_one_is_told_by_its_words \
    health_pull::tests::a_childs_errors_neither_stall_it_nor_spoil_its_answer \
    health_pull::tests::the_threaded_reader_of_errors_ends_with_the_child \
    health_state::tests::a_node_that_does_not_report_is_unknown_and_no_incident; do
    cargo test --manifest-path "$fixture/source/node-monitor/Cargo.toml" --lib -j "${CARGO_BUILD_JOBS:-4}" \
        "$name" -- --exact | tee "$RUN_EVIDENCE/5983-${name##*::}.log"
    expect_cargo_pass "$RUN_EVIDENCE/5983-${name##*::}.log" "$name"
done
finish_run
