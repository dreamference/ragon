#!/usr/bin/env bash
# est_minutes=2 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6451}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6451 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
# The commit's own files, as in a clean checkout: nothing that is installed or built in this one comes along.
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
cd "$fixture/source/desktop/ui"
install_js
[[ ! -e ../electron/node_modules ]]
npm run build
[[ -s dist/index.html ]]
npm test -- src/declaredPackages.test.ts --reporter=json --outputFile="$RUN_EVIDENCE/packages.json"
expect_vitest_passes "$RUN_EVIDENCE/packages.json" 1
finish_run
