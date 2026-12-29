#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared
# Issue #2575: a window hears once that the command sandbox cannot start.
set -uo pipefail
trap 'printf "RUN-RESULT issue=2575 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 2575 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks || exit 1
prepare_ragon || exit 1
check_2575 || exit 1
[[ $failed == 0 ]] || exit 1
finish_run
