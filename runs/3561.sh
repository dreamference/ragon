#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=platform-specific
# Issue #3561: at `/airgapped on` a command reaches no login manager and no NetBird, and the login's seals count.
set -uo pipefail
trap 'printf "RUN-RESULT issue=3561 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 3561 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks || exit 1
prepare_ragon || exit 1
check_3561 || exit 1
[[ $failed == 0 ]] || exit 1
finish_run
