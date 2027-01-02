#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -eu
exec bash "$(dirname "$0")/4801.sh" 4808 \
    tests/test_cli_controller_misc_dispatch.py::test_logs_mcp_lists_lifecycle_entries \
    tests/test_cli_controller_misc_dispatch.py::test_the_log_database_is_opened_read_only_wherever_it_is
