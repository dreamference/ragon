#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: an IPv6-only listener on the gate's port does not stop a restart; a dual-stack one still does, as does one ss cannot tell about.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5485 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 4 \
    tests/test_service_port_conflicts.py::test_gate_restart_allows_disjoint_v6only_listener \
    tests/test_service_port_conflicts.py::test_a_dual_stack_listener_still_takes_the_ipv4_port \
    tests/test_service_port_conflicts.py::test_an_ipv6_listener_and_an_ipv4_wildcard
finish_run
