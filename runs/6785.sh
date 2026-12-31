#!/usr/bin/env bash
# Run script of #6785: automation_update refuses a project folder that is not plain and absolute.
# est_minutes=2 needs=none platform=linux kit=none scope=shared tools=npm
# The test makes its own home in a private folder; no model, no app, no display.
set -uo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
platform=${RUN_PLATFORM:-linux}
source "$repo/runs/common.bash" || exit 1
# Before the tool check: it has to look where the run will look.
export PATH="$PATH:/opt/homebrew/bin:$HOME/.nvm/versions/node/v24.19.0/bin:$HOME/.local/bin"
check_run_tools "$0" || exit 1
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6785.XXXXXX") || exit 1
fixture=$(cd "$fixture" && pwd -P)
evidence=${RUN_EVIDENCE:-}
if [[ -n $evidence ]]; then mkdir -p "$evidence" && evidence=$(cd "$evidence" && pwd -P); else evidence=$fixture; fi

# The #6785 cases, all passed and exactly 6 of them.
check() {
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    mkdir -p "$fixture/ragon-rs" || return 1
    (cd "$repo" && tar --exclude=node_modules --exclude=target -cf - desktop ragon-rs/web) | tar -xf - -C "$fixture" || return 1
    # RUN_REPO is read only, and the copy would be too.
    chmod -R u+rwX "$fixture/desktop" "$fixture/ragon-rs" || return 1
    (
        cd "$fixture/desktop/ui" &&
            npm ci --ignore-scripts --no-audit --no-fund &&
            npx vitest run src/automationtool.test.ts -t '#6785' --reporter=json --outputFile="$evidence/6785.json" &&
            node -e 'const r = require(process.argv[1]); process.exit(r.success && r.numPassedTests === Number(process.argv[2]) ? 0 : 1)' \
                "$evidence/6785.json" 6
    ) >"$evidence/6785.log" 2>&1 || { tail -n 30 "$evidence/6785.log"; return 1; }
}

result=PASS
check || result=FAIL
rm -rf -- "${fixture:?}"
echo "RUN-RESULT issue=6785 result=$result platform=$platform head=$head needs=none"
[[ $result == PASS ]]
