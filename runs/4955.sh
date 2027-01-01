#!/usr/bin/env bash
# Package #4955: what the desktop app starts leaves nothing behind (#1168, #4163, #4174, #4341), the live tests'
# own Python (#3026), the browser cards' keys (#3433, #3587).
# Needs Node with npm, git and Python 3.11 or later; no model, no GPU. On Windows the same command also runs the
# cases that need cmd.exe and a job object (in Git Bash).
# est_minutes=5
set -u
cd "$(dirname "$0")/.." || exit 1
result=PASS
logs=$(mktemp -d) || exit 1
trap 'rm -rf -- "$logs"' EXIT

# One package: its packages, its types, then the named tests. The three run side by side; each keeps its own log.
part() {
    local failed=0
    cd "$1" || return 1
    shift
    [ -d node_modules ] || ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund || return 1
    npm run typecheck || { echo "FAILED: types"; failed=1; }
    npx vitest run "$@" || { echo "FAILED: tests"; failed=1; }
    return $failed
}

part desktop/electron src/ask.test.ts src/platform.test.ts src/advisor.test.ts src/start.test.ts \
    src/server.test.ts src/timed.test.ts src/main-router.test.ts >"$logs/electron" 2>&1 & electron=$!
part desktop/ui src/admin/liveRagon.test.ts src/AppWorkCards.test.tsx >"$logs/ui" 2>&1 & ui=$!
part ide/vscode src/session.test.ts src/node.test.ts >"$logs/vscode" 2>&1 & vscode=$!
wait "$electron" || result=FAIL
wait "$ui" || result=FAIL
wait "$vscode" || result=FAIL
for log in electron ui vscode; do echo "== $log"; cat "$logs/$log"; done

# Windows: the one case that switches this user's command extensions off, and back. By itself, so no other test's
# cmd.exe reads the setting meanwhile.
case "$(uname -s)" in
    MINGW*|MSYS*)
        (cd desktop/electron && RAGON_TEST_CMD_SETTING=1 npx vitest run src/start.test.ts -t "command extensions switched off") || result=FAIL ;;
esac

echo "RUN-RESULT issue=4955 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
[ "$result" = PASS ]
