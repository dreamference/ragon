#!/usr/bin/env bash
# est_minutes=1 needs=none tools=pwsh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s)}
finish() {
    local status=$? result=FAIL
    trap - EXIT
    if [[ $status == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6455 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT

pwsh -NoLogo -NoProfile -File "$root/tests/windows/install-node.tests.ps1" -FreshSidecarsOnly
