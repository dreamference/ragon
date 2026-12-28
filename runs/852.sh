#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
# Verify the short and release12 stages: row coverage, deferrals, the answer row and Mac engine recovery,
# with local fixtures.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 852 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 31 \
    tests/test_amd_linux_node_gate.py::test_short_stage_runs_only_required_amd_rows \
    tests/test_mac_node_gate.py::test_short_stage_lists_every_required_mac_row \
    'tests/test_mac_node_gate.py::test_real_run_g16_needs_a_new_engine_pid_after_the_kill[short]' \
    tests/test_mac_node_gate.py::test_short_stage_requires_mac_engine_kill \
    tests/test_amd_linux_node_gate.py::test_release12_stage_requires_exactly_its_named_rows \
    tests/test_mac_node_gate.py::test_release12_stage_requires_exactly_its_named_mac_rows \
    tests/test_mac_node_gate.py::test_only_release12_takes_a_64_gb_mac \
    'tests/test_mac_node_gate.py::test_real_run_g16_needs_a_new_engine_pid_after_the_kill[release12]'
finish_run
