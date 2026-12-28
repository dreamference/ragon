#!/usr/bin/env bash
# est_minutes=6
# On Windows, run this script in Git Bash for the native #4546 task receipt.
# The individual Windows command, after npm ci in desktop/electron:
# npm --prefix desktop/electron test -- src/tasks.test.ts -t '#4546'
set -eu

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
case "$(uname -s)" in
    Linux) platform=linux ;;
    Darwin) platform=macos ;;
    MINGW*|MSYS*|CYGWIN*) platform=windows ;;
    *) platform=unknown ;;
esac
finish() {
    rc=$?
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4683 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap finish EXIT

npm --prefix desktop/ui ci --ignore-scripts --no-audit --no-fund --prefer-offline
npm --prefix desktop/electron ci --ignore-scripts --no-audit --no-fund --prefer-offline

npm --prefix desktop/ui test -- src/account.test.ts -t '#4683'
npm --prefix desktop/electron test -- src/platform.test.ts -t '#4546'
if [ "$platform" = windows ]; then
    npm --prefix desktop/electron test -- src/tasks.test.ts -t '#4546'
else
    npm --prefix desktop/electron test -- src/desk-undo.test.ts -t '#4695'
fi
