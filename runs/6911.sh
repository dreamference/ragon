#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=platform-specific tools=python3.11
# covers: An install and `ragon update` on Linux judge the running web, chat and sync services by the program they run, start the old ones again under the install lock, leave a stopped one stopped, and name the command for one that does not come back or cannot be looked at.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6911 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit
cd "$RUN_REPO"
RAGON_LINUX_UPDATE_BIN=$(linux_launcher)
export RAGON_LINUX_UPDATE_BIN
prepare_run_python
run_pytest 28 tests/test_linux_update_services.py tests/test_linux_node_update.py \
    -k 'not migrates_from_the_installed_venv'
finish_run
