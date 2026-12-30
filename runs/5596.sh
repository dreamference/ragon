#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5596 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
if [[ $RUN_PLATFORM == mac ]]; then
    RAGON_STAND_IN_BIN="$RUN_KIT/bin/ragon"
    test -x "$RAGON_STAND_IN_BIN" || exit 1
else
    RAGON_STAND_IN_BIN=$(linux_launcher) || exit 1
fi
export RAGON_STAND_IN_BIN
prepare_run_python pexpect pyte || exit 1
cd "$RUN_REPO"
run_pytest 7 -o addopts= tests/test_ragon_session_with_stand_in.py \
    -k 'test_plain_interactive_start_has_no_cli_override_warning or test_reopening_a_saved_session_reports_only_user_cli_overrides or test_remote_sessions_reports_only_user_cli_overrides_in_compat_mode or test_remote_sessions_does_not_blame_cli_overrides_when_the_daemon_environment_differs'
finish_run
