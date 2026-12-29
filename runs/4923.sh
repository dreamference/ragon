#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: the desktop app refuses to remove a clean worktree while only its detached HEAD holds its commits, says what to do, and removes it once a branch holds them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4923 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1

# suite FOLDER TEST-FILE EXPECTED
suite() {
    local name
    name=$(basename "$1")
    (
        cd "$fixture/source/desktop/$1" &&
            npm ci --ignore-scripts --no-audit --no-fund &&
            npx vitest run "$2" -t '#4923' --reporter=json --outputFile="$RUN_EVIDENCE/$name.json" &&
            expect_vitest_passes "$RUN_EVIDENCE/$name.json" "$3" '#4923'
    ) > "$RUN_EVIDENCE/$name.log" 2>&1 || { tail -n 30 "$RUN_EVIDENCE/$name.log"; return 1; }
}

# The two share nothing, so they run side by side.
suite electron src/worktree.test.ts 2 & electron=$!
suite ui src/appWorktrees.test.tsx 2 & ui=$!
failed=0
wait "$electron" || failed=1
wait "$ui" || failed=1
[[ $failed == 0 ]] || exit 1
finish_run
