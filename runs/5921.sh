#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,npm
set -euo pipefail

result=FAIL
head=unknown
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    printf 'RUN-RESULT issue=5921 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-5921}" == 5921 && "${RUN_HEAD:-$head}" == "$head" ]]
cd "$repo/desktop/ui"
if [[ ! -x node_modules/.bin/vitest ]]; then
    npm ci --ignore-scripts --no-audit --no-fund
fi
npm test -- src/appWorktrees.test.tsx -t "browser profile and logout"
result=PASS
