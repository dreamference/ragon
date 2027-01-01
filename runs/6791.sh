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

copy_source desktop ragon-rs
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
(cd ../ui && install_js) 2>&1 | tee "$RUN_EVIDENCE/npm-ui.log"
# A test marked as an expected failure, or left out, reports nothing about the product.
if grep -nE '\.(fails|skip|todo)\b.*#6791' src/mcpb.test.ts src/main-router.test.ts ../ui/src/McpBundles.test.tsx; then
    printf '%s\n' 'A #6791 test is marked as failing or left out' >&2
    exit 1
fi
# An earlier run's results must not be read as this one's.
rm -f "$RUN_EVIDENCE/mcpb.json" "$RUN_EVIDENCE/mcpb-ui.json"
# Both parts run, so that the log names every failure; the check below reads the two results.
npx vitest run src/mcpb.test.ts src/main-router.test.ts -t '#6791' --reporter=default --reporter=json \
    --outputFile="$RUN_EVIDENCE/mcpb.json" 2>&1 | tee "$RUN_EVIDENCE/mcpb.log" || true
(cd ../ui && npx vitest run src/McpBundles.test.tsx -t '#6791' --reporter=default --reporter=json \
    --outputFile="$RUN_EVIDENCE/mcpb-ui.json") 2>&1 | tee "$RUN_EVIDENCE/mcpb-ui.log" || true
node -e '
const results = process.argv.slice(1).map(file => require(file));
const tests = results.flatMap(r => r.testResults).flatMap(f => f.assertionResults);
const missing = [
  "sweeps what an interrupted install left, and brings the stranded bundle back",
  "an install and a removal put a stranded bundle back first",
  "a listing during a replacement leaves the folder it moved aside",
  "a listing leaves the folders another process is installing with",
  "a removal and an install are refused while another process is installing",
  "a removal waits for another process\u0027s install to finish",
  "a removal that waited for another process\u0027s install takes out the server it wrote too",
  "a removal refused while another process is installing leaves the server",
  "a Remove that waits for a replacement takes out the server the replacement wrote, with its folder",
  "a differently capitalized replacement leaves one server key",
  "a queued Remove clears the key of a differently capitalized replacement",
  "an uncleared differently capitalized backup does not block a distinct bundle",
  "leaves config.toml to the main process, which holds the bundles, when a removal is refused",
  "a removal fails when the bundles cannot be looked at",
  "a removal fails when an older folder of the same name in other capitals cannot be removed",
  "a removal keeps the folder when the server cannot be taken out, and takes the server out when the folder is gone",
  "a process killed while installing holds nothing back",
  "a removal and an install fail when the stranded bundle cannot be put back",
  "a removal fails and keeps the bundle when its older folder cannot be removed",
  "a listing and a removal make nothing in a home without bundles",
].filter(name => !tests.some(t => t.title === "#6791 " + name && t.status === "passed"));
for (const name of missing) console.error("not passed: " + name);
if (results.some(r => !r.success) || missing.length) process.exit(1);
' "$RUN_EVIDENCE/mcpb.json" "$RUN_EVIDENCE/mcpb-ui.json"
finish_run
