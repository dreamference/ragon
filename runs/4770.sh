#!/bin/sh
# Tracker #4770: hand-off, a worktree with the changes, Restore and a staged hunk keep text that is not UTF-8 byte for byte.
# Run from a committed checkout with git and Node 24. The tests make their own repositories in a temporary folder. shared code.
# est_minutes=2
set -u
cd "$(dirname "$0")/.." || exit 2
top=$(pwd)
head=$(git rev-parse HEAD 2>/dev/null || echo "${RUN_HEAD:-unknown}")
result=PASS
run() {
    dir=$1; shift
    cd "$top/desktop/$dir" || { result=FAIL; return; }
    echo "== $dir: $*"
    if [ ! -d node_modules ]; then npm ci --ignore-scripts || { result=FAIL; return; }; fi
    "$@" || result=FAIL
}
run electron npx --no-install vitest run src/git.test.ts src/worktree.test.ts src/start.test.ts -t '#4770'
run ui npx --no-install vitest run src/review.test.ts src/diff.test.ts
echo "RUN-RESULT issue=4770 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
