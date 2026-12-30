#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=5641
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5641 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive HEAD desktop | tar -xf - -C "$fixture"
ln -s "$RUN_REPO/ragon-rs" "$fixture/ragon-rs"
ln -s "$RUN_REPO/tests" "$fixture/tests"
cd "$fixture/desktop/electron"
npm ci --no-audit --no-fund --ignore-scripts
npm test -- src/file-edit.test.ts src/userfs.test.ts src/toml.test.ts
finish_run
