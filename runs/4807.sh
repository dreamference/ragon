#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# The first run, the server commands and the endpoint table use the configured port.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4807 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/config-ports.bash" || exit 1
prove_config 10 \
    tests/test_first_run.py::test_init_starts_the_server_on_the_configured_port \
    tests/test_first_run.py::test_init_refuses_to_launch_for_a_local_url_without_a_port \
    tests/test_cli_spec.py::test_server_start_resolves_the_configured_port \
    tests/test_cli_spec.py::test_server_logs_use_the_configured_port \
    tests/test_cli_spec.py::test_server_stop_and_remove_take_down_the_server_and_its_gate \
    tests/test_cli_spec.py::test_endpoints_prints_the_documented_tables || exit 1
finish_run
