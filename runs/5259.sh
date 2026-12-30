#!/usr/bin/env bash
# est_minutes=3 needs=two-nodes platform=mac scope=platform-specific tools=git,ragon-admin
# Run on the fixture primary. RUN_MAC_NODE names its paired, installed Mac node.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5259 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=two-nodes'
: "${RUN_MAC_NODE:?set the paired installed Mac node name}"

repo="$fixture/proof-5259"
git init -q "$repo"
cd "$repo"
printf '%s\n' "$RUN_HEAD" > input
git add input
git -c user.name=fixture -c user.email=fixture@example.invalid commit -qm fixture
ragon-admin node run "$RUN_MAC_NODE" -- /bin/sh -ec \
    'test "$(uname -s)" = Darwin
     plist=/Library/LaunchDaemons/ai.dreamference.ragon-node.plist
     test "$(/usr/bin/plutil -extract UserName raw "$plist")" = _ragon
     test "$(id -un)" = _ragon
     /usr/bin/plutil -extract ProgramArguments xml1 -o - "$plist" | grep -Fq "<string>--jobs-dir</string>"
     cp input result' | tee "$RUN_EVIDENCE/job.log"
branch=$(git for-each-ref --format='%(refname:short)' refs/heads/job/)
[[ $branch == job/* ]]
[[ $(git show "$branch:result") == "$RUN_HEAD" ]]
ragon-admin node jobs "$RUN_MAC_NODE" | tee "$RUN_EVIDENCE/jobs.log"
grep -Fq -- "${branch#job/}" "$RUN_EVIDENCE/jobs.log"
finish_run
