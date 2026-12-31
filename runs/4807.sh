#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -eu
exec bash "$(dirname "$0")/config-ports.bash" 4807 \
    tests/test_first_run.py::test_init_starts_the_server_on_the_configured_port \
    tests/test_first_run.py::test_init_refuses_to_launch_for_a_local_url_without_a_port \
    tests/test_cli_spec.py::test_server_start_resolves_the_configured_port \
    tests/test_cli_spec.py::test_server_logs_use_the_configured_port \
    tests/test_cli_spec.py::test_server_stop_and_remove_take_down_the_server_and_its_gate \
    tests/test_cli_spec.py::test_endpoints_prints_the_documented_tables
