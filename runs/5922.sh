#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail

result=FAIL
head=unknown
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    printf 'RUN-RESULT issue=5922 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-5922}" == 5922 && "${RUN_HEAD:-$head}" == "$head" ]]
cd "$repo/desktop/ui"
if [[ ! -x node_modules/.bin/vitest ]]; then
    npm ci --no-audit --no-fund
fi
npm test -- src/appWorktrees.test.tsx src/prefs.test.ts --maxWorkers=4 -t "browser Workspace preferences|merges another tab.s changes from the same account key"
result=PASS
