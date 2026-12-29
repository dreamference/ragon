#!/usr/bin/env bash
# est_minutes=70 needs=none platform=linux,spark,mac scope=platform-specific
# Package #4942, the sandbox and closed sessions: all of #1037, #3561, #3563, #3750, #2575 and #4120 that this platform has.
set -uo pipefail
trap 'printf "RUN-RESULT issue=4942 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 4942 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks codex || exit 1
prepare_ragon || exit 1
check_4942 || exit 1
check_1037 || exit 1
check_3561 || exit 1
check_3750 || exit 1
if [[ $RUN_PLATFORM != mac ]]; then
    check_3563 || exit 1
    check_2575 || exit 1
    check_4120 || exit 1
fi
[[ $failed == 0 ]] || exit 1
finish_run
