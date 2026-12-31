#!/usr/bin/env bash
# est_minutes=4 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
# The desktop's stand-in tests pass where the temporary folder is a link, as on GitHub's Macs.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6533 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
mkdir "$fixture/real-temp"
ln -s "$fixture/real-temp" "$fixture/temp"
export TMPDIR="$fixture/temp"
cd "$fixture/source/desktop/electron"
install_js
selection='whatever ComSpec says|ends what was held with it|starts nothing where Windows does not hold'
npm test -- src/server.test.ts -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/server.json"
expect_vitest_passes "$RUN_EVIDENCE/server.json" 3 "$selection"
finish_run
