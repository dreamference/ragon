#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4726 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tzlocal>=5.0'
cd "$RUN_REPO"
cases=(
    tests/test_accounts_migrate.py::test_primary_self_and_pin
    tests/test_accounts_migrate.py::test_a_pin_is_unfinished_while_the_search_port_cannot_be_looked_at
    tests/test_node_primary_only.py::test_an_open_search_that_cannot_be_looked_at_keeps_the_port_step_pending
    tests/test_sidecar_network.py::test_a_missing_docker_client_says_nothing_where_the_container_may_run
    tests/test_sidecar_network.py::test_a_machine_without_a_docker_client_publishes_no_search
    tests/test_sidecar_network.py::test_a_docker_client_that_may_not_run_is_still_an_error
)
expected=7
if [[ $(uname -s) == Linux && $(id -u) != 0 ]]; then
    cases+=(tests/test_cluster_door.py::test_a_join_and_a_leave_between_two_looks_leave_the_door_its_own_authority)
    expected=8
fi
run_pytest "$expected" "${cases[@]}"
finish_run
