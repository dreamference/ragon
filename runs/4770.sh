#!/usr/bin/env bash
# Run script of #4770: moving or staging changes keeps non-UTF-8 text files byte for byte.
# est_minutes=2 needs=none platform=linux,mac,spark kit=none scope=shared
# The tests make their own scratch git repositories in a private folder; no model, no app, no display.
set -uo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
default_platform=linux
if [[ $(uname -s) == Darwin ]]; then default_platform=mac; fi
platform=${RUN_PLATFORM:-$default_platform}
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4770.XXXXXX")
fixture=$(cd "$fixture" && pwd -P)
evidence=${RUN_EVIDENCE:-}
if [[ -n $evidence ]]; then mkdir -p "$evidence" && evidence=$(cd "$evidence" && pwd -P); else evidence=$fixture; fi

run_suite() {
    local pkg=$1 expected=$2
    shift 2
    (
        cd "$fixture/desktop/$pkg" &&
            npm ci --ignore-scripts --prefer-offline --no-audit --no-fund &&
            ./node_modules/.bin/vitest run "$@" -t '#4770' --reporter=json --outputFile="$evidence/$pkg.json" &&
            node -e 'const r = require(process.argv[1]); process.exit(r.success && r.numPassedTests === Number(process.argv[2]) ? 0 : 1)' \
                "$evidence/$pkg.json" "$expected"
    ) >"$evidence/$pkg.log" 2>&1 || { tail -n 40 "$evidence/$pkg.log"; return 1; }
}

check() {
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    export PATH="$PATH:/opt/homebrew/bin:$HOME/.nvm/versions/node/v24.19.0/bin:$HOME/work/node-dl/node-v24.19.0-linux-arm64/bin:$HOME/work/node-dl/node-v24.19.0-linux-x64/bin"
    mkdir -p "$fixture/ragon-rs" || return 1
    (cd "$repo" && tar --exclude=node_modules --exclude=target -cf - desktop ragon-rs/web) | tar -xf - -C "$fixture" || return 1
    local electron ui failed=0
    run_suite electron 2 src/worktree.test.ts src/git.test.ts & electron=$!
    run_suite ui 1 src/reviewActions.test.tsx & ui=$!
    wait "$electron" || failed=1
    wait "$ui" || failed=1
    return "$failed"
}

result=FAIL
if check; then result=PASS; fi
rm -rf -- "$fixture"
echo "RUN-RESULT issue=4770 result=$result platform=$platform head=$head needs=none"
if [[ $result == PASS ]]; then exit 0; else exit 1; fi
