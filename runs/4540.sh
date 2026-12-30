#!/usr/bin/env bash
# needs=model platform=mac est_minutes=35 tools=python3.11,git
set -euo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)}
rc=0
RUN_WRAPPER_RECEIPT=1 "${RUN_PYTHON:-python3}" "$repo/runs/4540.py" mac || rc=$?
[[ $rc -eq 75 ]] && exit 75
result=FAIL
[[ $rc -eq 0 ]] && result=PASS
head=${RUN_HEAD:-unknown}
[[ $head =~ ^[0-9a-f]{40}$ ]] || head=unknown
platform=${RUN_PLATFORM:-unknown}
case "$platform" in linux|spark|mac|windows) ;; *) platform=unknown ;; esac
printf 'RUN-RESULT issue=4540 result=%s platform=%s head=%s needs=model\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
