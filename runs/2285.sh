#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=${RUN_ISSUE:-2285}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 2285 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js
trace="$RUN_EVIDENCE/handoff-git.jsonl"
: > "$trace"
GIT_TRACE2_EVENT="$trace" npm test -- src/handoff.test.ts
grep -Eq '"event":"cmd_name".*"name":"commit"' "$trace"
if grep -Eq '"argv":\["git","(maintenance","run|gc)","--auto"' "$trace"; then
    printf '%s\n' 'A handoff fixture Git command started automatic maintenance.' >&2
    exit 1
fi
finish_run
