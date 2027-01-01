#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=platform-specific kit=none
# Run script for #4511: the editor tests that were red on native Windows. Here only the one cause that every system
# shows, and that nothing else broke; runs/4511.ps1 is the proof on Windows itself.
# Installs the locked packages of ide/vscode, which takes the network or a filled npm cache.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
# A Unix socket path is at most 107 bytes long (103 on a Mac): the sockets lie under this folder.
export TMPDIR=/tmp
start_run 4511 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ide desktop ragon-rs contracts dreamference
cd "$fixture/source/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
# By name, so a filter that matches nothing does not pass.
NO_COLOR=1 npx vitest run src/extension.test.ts -t 'other case of its drive letter \(#4511\)' --maxWorkers=2 2>&1 | tee "$RUN_EVIDENCE/drive.log"
grep -Eq 'Tests +1 passed' "$RUN_EVIDENCE/drive.log" || exit 1
NO_COLOR=1 npx vitest run src/ipc.test.ts -t 'bounds Unix socket paths under SUN_LEN' --maxWorkers=2 2>&1 | tee "$RUN_EVIDENCE/paths.log"
grep -Eq 'Tests +1 passed' "$RUN_EVIDENCE/paths.log" || exit 1
NO_COLOR=1 npx vitest run src/ipc.test.ts src/ide-link.test.ts src/context.test.ts src/extension.test.ts --maxWorkers=2 >"$RUN_EVIDENCE/files.log" 2>&1 || exit 1
grep -Eq 'Test Files +4 passed' "$RUN_EVIDENCE/files.log" || exit 1
finish_run
