#!/usr/bin/env bash
# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6590 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference scripts tests pyproject.toml || exit 1
cd "$fixture/source"
run_pytest 2 \
    tests/test_cli_controller_server_start.py::test_server_start_gives_the_engine_the_drafter_that_init_saved \
    tests/test_server_start_ready.py::test_a_detached_load_interrupt_stops_the_new_container
finish_run
