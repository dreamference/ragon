#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_ISSUE="${RUN_ISSUE:-4408}"
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
    export RUN_EVIDENCE
fi
source "$RUN_REPO/runs/common.bash"
start_run 4408 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# macOS bash 3.2 does not always stop on a failed command, so every check says it itself.
fail() { printf '%s\n' "FAIL: $1" >&2; exit 1; }
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors || fail 'copy of the sources'
pattern='#4408'
cd "$fixture/source/desktop/electron" || fail 'no electron sources'
install_js || fail 'electron dependencies'
npm test -- src/main-router.test.ts -t "$pattern" --reporter=json --outputFile="$RUN_EVIDENCE/main.json" || fail 'main-process tests'
expect_vitest_passes "$RUN_EVIDENCE/main.json" 8 "$pattern" || fail 'main-process count'
cd "$fixture/source/desktop/ui" || fail 'no ui sources'
install_js || fail 'ui dependencies'
npm test -- src/appSignedOut.test.tsx -t "$pattern" --reporter=json --outputFile="$RUN_EVIDENCE/ui.json" || fail 'window tests'
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 4 "$pattern" || fail 'window count'
finish_run
