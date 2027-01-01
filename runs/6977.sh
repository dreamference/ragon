#!/usr/bin/env bash
# Tracker #6977: initialize the isolated Git fixture and save both line endings.
# est_minutes=3 needs=none platform=linux,mac,windows scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6977
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
case $(uname -s) in
    MINGW*|MSYS*|CYGWIN*) default_platform=windows ;;
    Darwin) default_platform=mac ;;
    *) default_platform=linux ;;
esac
export RUN_PLATFORM=${RUN_PLATFORM:-$default_platform}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6977 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/vectors contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1
selection='bug #6977|bug #6320'
npm test -- src/diff.test.ts -t "$selection" --maxWorkers=1 --reporter=json --outputFile="$RUN_EVIDENCE/6977.json"
expect_vitest_passes "$RUN_EVIDENCE/6977.json" 3 "$selection"
finish_run
