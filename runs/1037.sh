#!/usr/bin/env bash
# est_minutes=20 needs=none platform=mac scope=platform-specific
# Issue #1037: a command in `ragon sandbox` cannot type into the user's terminal, or it is not started.
set -uo pipefail
trap 'printf "RUN-RESULT issue=1037 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 1037 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks codex || exit 1
prepare_ragon || exit 1
check_1037 || exit 1
[[ $failed == 0 ]] || exit 1
finish_run
