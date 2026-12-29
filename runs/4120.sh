#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux,spark scope=shared kit=none
# Issue #4120: Codex's proxy test passes where the build folder is a link.
set -uo pipefail
trap 'printf "RUN-RESULT issue=4120 result=FAIL platform=%s head=%s needs=none\n" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"; exit 1' EXIT
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/4942-checks.bash" || exit 1
start_run 4120 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_checks codex || exit 1
check_4120 || exit 1
[[ $failed == 0 ]] || exit 1
finish_run
