#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6791}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6791 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop/electron desktop/shared
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npx vitest run src/mcpb.test.ts --reporter=json \
    --outputFile="$RUN_EVIDENCE/mcpb.json" 2>&1 | tee "$RUN_EVIDENCE/mcpb.log"
node -e '
const r = require(process.argv[1]);
const t = r.testResults.flatMap(f => f.assertionResults);
if (!r.success || !t.some(x => x.fullName.includes("#6791") && x.status === "passed")) process.exit(1);
' "$RUN_EVIDENCE/mcpb.json"
finish_run
