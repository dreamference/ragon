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
# A test marked as an expected failure, or left out, reports nothing about the product.
if grep -nE '\.(fails|skip|todo)\b.*#6791' src/mcpb.test.ts; then
    printf '%s\n' 'A #6791 test is marked as failing or left out' >&2
    exit 1
fi
npx vitest run src/mcpb.test.ts -t '#6791' --reporter=json \
    --outputFile="$RUN_EVIDENCE/mcpb.json" 2>&1 | tee "$RUN_EVIDENCE/mcpb.log"
node -e '
const r = require(process.argv[1]);
const tests = r.testResults.flatMap(f => f.assertionResults);
const missing = [
  "sweeps what an interrupted install left, and brings the stranded bundle back",
  "an install and a removal put a stranded bundle back first",
  "a listing during a replacement leaves the folder it moved aside",
  "a listing leaves the folders another process is installing with",
  "a removal and an install are refused while another process is installing",
  "a removal waits for another process\u0027s install to finish",
  "a process killed while installing holds nothing back",
  "a removal and an install fail when the stranded bundle cannot be put back",
  "a removal fails and keeps the bundle when its older folder cannot be removed",
  "a listing and a removal make nothing in a home without bundles",
].filter(name => !tests.some(t => t.title === "#6791 " + name && t.status === "passed"));
for (const name of missing) console.error("not passed: " + name);
if (!r.success || missing.length) process.exit(1);
' "$RUN_EVIDENCE/mcpb.json"
finish_run
