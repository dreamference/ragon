#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific tools=python3.11
# covers: An install and `ragon update` on Linux start the running web, chat and sync services again on the new programs, leave a stopped one stopped, and end with an error when one does not come back.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6911 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
RAGON_LINUX_UPDATE_BIN=$(linux_launcher)
export RAGON_LINUX_UPDATE_BIN
prepare_run_python
run_pytest 10 tests/test_linux_update_services.py \
    tests/test_linux_node_update.py::test_ragon_update_restarts_the_services_that_run_a_replaced_program
finish_run
