#!/usr/bin/env bash
# est_minutes=12 needs=none platform=mac scope=platform-specific kit=none
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.bash"
start_run 3965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ide/vscode desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/ui-deps.log"
cd "$fixture/source/ide/vscode"
install_js 2>&1 | tee "$RUN_EVIDENCE/editor-deps.log"
npm test -- src/extension.test.ts -t "title bar's Accept follows|the change of a request the title bar cannot answer" \
    --reporter=dot 2>&1 | tee "$RUN_EVIDENCE/approvals.log"

require_mac_session
editor="$fixture/editor/Visual Studio Code.app/Contents/MacOS/Electron"
mkdir "$fixture/editor"
curl -fLSs --max-time 180 https://update.code.visualstudio.com/1.110.0/darwin-arm64/stable -o "$fixture/editor.zip"
ditto -x -k "$fixture/editor.zip" "$fixture/editor"
test -x "$editor"
npm run build 2>&1 | tee "$RUN_EVIDENCE/build.log"
node test/ide-link/run-diffs.cjs "$editor" 2>&1 | tee "$RUN_EVIDENCE/title-bar.log"
