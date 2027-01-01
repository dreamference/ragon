#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
# Run script for #6634: VS Code and the desktop app watch CODEX_HOME again after it was removed and made again.
# Installs the locked packages of ide/vscode and desktop/electron, which takes the network or a filled npm cache.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6634 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ide desktop ragon-rs contracts dreamference
cd "$fixture/source/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
# Real folders are removed and made again; by name, so a filter that matches nothing does not pass.
NO_COLOR=1 npx vitest run src/extension.test.ts -t '\(#6634\)|\(F3\)' --maxWorkers=2 2>&1 | tee "$RUN_EVIDENCE/ide.log"
grep -Eq 'Tests +4 passed' "$RUN_EVIDENCE/ide.log" || exit 1
cd "$fixture/source/desktop/electron"
npm ci --no-audit --no-fund --ignore-scripts >>"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
NO_COLOR=1 npx vitest run src/signin-follow.test.ts -t '#6634' --maxWorkers=2 2>&1 | tee "$RUN_EVIDENCE/desktop.log"
grep -Eq 'Tests +1 passed' "$RUN_EVIDENCE/desktop.log" || exit 1
finish_run
