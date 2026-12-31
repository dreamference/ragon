#!/usr/bin/env bash
# est_minutes=8 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
# covers: A one-time password in the VS Code panel leads to the new-password step, and the extension host answers it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6071 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared desktop/electron ragon-rs/web ide/vscode
selection='one-time password leads to the new-password step'
cd "$fixture/source/desktop/electron"
install_js
cd "$fixture/source/ide/vscode"
install_js
npm test -- src/account.test.ts -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/ide.json"
expect_vitest_passes "$RUN_EVIDENCE/ide.json" 1 "$selection"
cd "$fixture/source/desktop/ui"
install_js
panel='one-time password in the editor panel offers'
npm test -- src/AppEditorAccountGate.test.tsx -t "$panel" --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 1 "$panel"
finish_run
