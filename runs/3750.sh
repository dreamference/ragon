#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=platform-specific
# Issue #3750: an offline tool server has a network and process space of its own, or it is refused.
set -uo pipefail
trap 'printf "RUN-RESULT issue=3750 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 3750 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks || exit 1
prepare_ragon || exit 1
check_3750 || exit 1
[[ $failed == 0 ]] || exit 1
finish_run
