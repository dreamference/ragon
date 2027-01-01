#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11,git
# Run script for #6973: the built ragon sends an Advisor's words to a window and to the terminal's status line while they arrive.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6973 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing program or terminal module fails here instead of being skipped.
export RAGON_BIN RAGON_RELEASE_GATE=1
prepare_run_python pexpect pyte || exit 1
cd "$RUN_REPO"
run_pytest 4 tests/test_advisor_stream_real_app_server.py \
    -k 'words_of_the_running_consult or arriving_advice_in_its_status_line' || exit 1
finish_run
