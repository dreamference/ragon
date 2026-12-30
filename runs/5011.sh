#!/usr/bin/env bash
# needs=model,gpu platform=spark,linux,mac est_minutes=90 tools=python3.11,git
set -euo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)}
rc=0
RUN_WRAPPER_RECEIPT=1 "${RUN_PYTHON:-python3}" "$repo/runs/5011.py" || rc=$?
[[ $rc -eq 75 ]] && exit 75
result=FAIL
[[ $rc -eq 0 ]] && result=PASS
head=${RUN_HEAD:-unknown}
[[ $head =~ ^[0-9a-f]{40}$ ]] || head=unknown
platform=${RUN_PLATFORM:-unknown}
case "$platform" in linux|spark|mac|windows) ;; *) platform=unknown ;; esac
printf 'RUN-RESULT issue=5011 result=%s platform=%s head=%s needs=model,gpu\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
