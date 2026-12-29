#!/usr/bin/env bash
# Run script of #4773: removing a worktree that holds another git repository's work is refused.
# est_minutes=2 needs=none platform=linux kit=none scope=shared tools=npm
# The tests make their own repositories in a private folder; no model, no app, no display.
set -uo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
platform=${RUN_PLATFORM:-linux}
source "$repo/runs/common.bash" || exit 1
# Before the tool check: it has to look where the run will look.
export PATH="$PATH:/opt/homebrew/bin:$HOME/.nvm/versions/node/v24.19.0/bin:$HOME/.local/bin"
check_run_tools "$0" || exit 1
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4773.XXXXXX")
fixture=$(cd "$fixture" && pwd -P)
evidence=${RUN_EVIDENCE:-}
if [[ -n $evidence ]]; then mkdir -p "$evidence" && evidence=$(cd "$evidence" && pwd -P); else evidence=$fixture; fi

# suite FOLDER TEST-FILE EXPECTED: the #4773 cases of one file, all passed and exactly that many.
suite() {
    local name
    name=$(basename "$1")
    (
        cd "$fixture/desktop/$1" &&
            npm ci --ignore-scripts --no-audit --no-fund &&
            npx vitest run "$2" -t '#4773' --reporter=json --outputFile="$evidence/$name.json" &&
            node -e 'const r = require(process.argv[1]); process.exit(r.success && r.numPassedTests === Number(process.argv[2]) ? 0 : 1)' \
                "$evidence/$name.json" "$3"
    ) >"$evidence/$name.log" 2>&1 || { tail -n 30 "$evidence/$name.log"; return 1; }
}

check() {
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    mkdir -p "$fixture/ragon-rs" || return 1
    (cd "$repo" && tar --exclude=node_modules --exclude=target -cf - desktop ragon-rs/web) | tar -xf - -C "$fixture" || return 1
    # RUN_REPO is read only, and the copy would be too.
    chmod -R u+rwX "$fixture/desktop" "$fixture/ragon-rs" || return 1
    local electron ui failed=0
    suite electron src/worktree.test.ts 59 & electron=$!
    suite ui src/appWorktrees.test.tsx 5 & ui=$!
    wait "$electron" || failed=1
    wait "$ui" || failed=1
    return "$failed"
}

result=PASS
check || result=FAIL
rm -rf -- "$fixture"
echo "RUN-RESULT issue=4773 result=$result platform=$platform head=$head needs=none"
[[ $result == PASS ]]
