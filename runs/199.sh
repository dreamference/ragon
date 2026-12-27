#!/usr/bin/env bash
# est_minutes=15
# Linux service-fixture row. RUN_KIT contains the matching watchdog and node monitor.
set -u
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
kit=${RUN_KIT:-}
platform=$(uname -sm | tr ' ' '-')
result=FAIL
if [[ $(uname -s) == Linux && -n "$head" && -n "$kit" &&
      -x "$kit/ragon-primary-watchdog" && -x "$kit/ragon-node-monitor" ]] &&
    python3 "$repo/scripts/ci/primary_watchdog_container.py" "$kit"; then
    result=PASS
fi
printf 'RUN-RESULT issue=199 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
