#!/usr/bin/env bash
# est_minutes=15 needs=screen platform=mac scope=platform-specific kit=none tools=npm
# covers: Native macOS title-bar request routing and offered answers. Windows requires its own run.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
export TMPDIR=/tmp
start_run 3965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=screen' || exit 1

copy_source ide/vscode desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/ui-deps.log"
cd "$fixture/source/ide/vscode"
install_js 2>&1 | tee "$RUN_EVIDENCE/editor-deps.log"
selection="title bar's Accept follows|the change of a request the title bar cannot answer"
npm test -- src/extension.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/approvals.json"
expect_vitest_passes "$RUN_EVIDENCE/approvals.json" 2 "$selection" || exit 1

require_mac_session || exit 1
editor="$fixture/editor/Visual Studio Code.app/Contents/MacOS/Electron"
mkdir "$fixture/editor"
curl -fLSs --max-time 180 https://update.code.visualstudio.com/1.110.0/darwin-arm64/stable -o "$fixture/editor.zip"
printf '%s  %s\n' 478a75757b3ed4c5675fe90abda340925997a824a1e5be8498f564dde0129805 \
    "$fixture/editor.zip" | shasum -a 256 -c - || exit 1
ditto -x -k "$fixture/editor.zip" "$fixture/editor"
test -x "$editor"
npm run build 2>&1 | tee "$RUN_EVIDENCE/build.log"
node test/ide-link/run-diffs.cjs "$editor" 2>&1 | tee "$RUN_EVIDENCE/title-bar.log"
grep -Fxq "the diffs' title bar passed in VS Code" "$RUN_EVIDENCE/title-bar.log" || exit 1

# Disable offered-answer and editor-group request binding in the disposable checkout.
node - <<'JS'
const fs = require("node:fs");
const path = "src/approvals.ts";
const source = fs.readFileSync(path, "utf8");
const controls = [
  ["offered: offeredFileAnswers(params.availableDecisions)", "offered: offeredFileAnswers(undefined)"],
  ["const shown = documents.shown(uri);", "void uri; const shown = documents.shown();"],
];
let reverted = source;
for (const [fixed, broken] of controls) {
  if (reverted.split(fixed).length !== 2) throw new Error(`Cannot construct the red control for ${fixed}`);
  reverted = reverted.replace(fixed, broken);
}
fs.writeFileSync(path, reverted);
JS
npm run build 2>&1 | tee "$RUN_EVIDENCE/build-red.log"
if node test/ide-link/run-diffs.cjs "$editor" > "$RUN_EVIDENCE/title-bar-red.log" 2>&1; then
    printf '%s\n' 'The title-bar control unexpectedly passed' >&2
    exit 1
fi
grep -Eq \
    -e '^AssertionError \[ERR_ASSERTION\]: a press that could be for either diff answers nothing$' \
    -e 'two diffs of several files, the right one active: expected|a diff of several files, and one of a single file, which is active: expected|the button above the left diff answers the left request' \
    "$RUN_EVIDENCE/title-bar-red.log" || exit 1
finish_run
