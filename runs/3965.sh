#!/usr/bin/env bash
# est_minutes=12 needs=none platform=mac scope=platform-specific kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 3965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ide/vscode desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/ui-deps.log"
cd "$fixture/source/ide/vscode"
install_js 2>&1 | tee "$RUN_EVIDENCE/editor-deps.log"
npm test -- src/extension.test.ts -t "title bar's Accept follows|the change of a request the title bar cannot answer" \
    --reporter=json --outputFile="$RUN_EVIDENCE/approvals.json"
node - "$RUN_EVIDENCE/approvals.json" <<'JS'
const { numPassedTests, numFailedTests, success } = require(process.argv[2]);
if (!success || numPassedTests !== 2 || numFailedTests) {
  throw new Error("Expected both title-action controls");
}
JS

require_mac_session
editor="$fixture/editor/Visual Studio Code.app/Contents/MacOS/Electron"
mkdir "$fixture/editor"
curl -fLSs --max-time 180 https://update.code.visualstudio.com/1.110.0/darwin-arm64/stable -o "$fixture/editor.zip"
ditto -x -k "$fixture/editor.zip" "$fixture/editor"
test -x "$editor"
npm run build 2>&1 | tee "$RUN_EVIDENCE/build.log"
node test/ide-link/run-diffs.cjs "$editor" 2>&1 | tee "$RUN_EVIDENCE/title-bar.log"
finish_run
