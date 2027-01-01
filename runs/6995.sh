#!/usr/bin/env bash
# Tracker #6995: check scheduler clock correction through the host's actual lock path.
# est_minutes=3 needs=none platform=linux,mac,windows scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6995
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
case $(uname -s) in
    MINGW*|MSYS*|CYGWIN*) default_platform=windows ;;
    Darwin) default_platform=mac ;;
    *) default_platform=linux ;;
esac
export RUN_PLATFORM=${RUN_PLATFORM:-$default_platform}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6995 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/vectors contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/npm-electron.log" 2>&1
selection='bug #5811'
expected=2
if [[ $default_platform != windows ]]; then
    selection+='|bug #6995'
    expected=3
fi
npm test -- src/automations.test.ts -t "$selection" --maxWorkers=1 --reporter=json --outputFile="$RUN_EVIDENCE/6995.json"
expect_vitest_passes "$RUN_EVIDENCE/6995.json" "$expected" "$selection"
finish_run
