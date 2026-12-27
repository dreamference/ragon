#!/bin/sh
# Tracker #4773: removing a managed worktree refuses while a nested git repository or submodule inside it holds work,
# Archive and Delete show the refusal and leave the chat as it was, and automatic clean-up continues past a refused worktree.
# Run from a committed checkout with git and Node 24. The tests build scratch git repositories in a temporary folder. shared code.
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
run electron npx --no-install vitest run src/worktree.test.ts -t '#4773'
run ui npx --no-install vitest run src/appWorktrees.test.tsx -t '#4773'
echo "RUN-RESULT issue=4773 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
