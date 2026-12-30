#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,windows scope=platform-specific kit=none tools=pwsh
set -u
repo=${RUN_REPO:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
result=FAIL
if "${RAGON_TEST_PWSH:-pwsh}" -NoProfile -File "$repo/tests/windows/install-node.tests.ps1" -PublicServiceOnly; then
    result=PASS
fi
printf 'RUN-RESULT issue=5738 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
