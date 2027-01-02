#!/usr/bin/env bash
# Proof of #4812 (the composer never recalls an incognito question's prompt). The other issues of the
# same branch are run by runs/4813.sh and 4815.sh to 4819.sh, which name their issue to this script.
# A filter that matches no test is a failure.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
set -u
issue=${RAGON_PROOF_ISSUE:-4812}
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s)-$(uname -m)}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

fixture=$(mktemp -d) || fail "no temporary folder"
git -C "$repo" archive "$head" desktop ragon-rs | tar -xmf - -C "$fixture" || fail "the head could not be unpacked"
# Without the workspace manifest above it the web crate is its own workspace (as in runs/426.sh).
rm -f "$fixture/ragon-rs/Cargo.toml"

# vitest DIR FILE [NAME-FILTER]
ui() {
    cd "$fixture/desktop/$1" || fail "no $1"
    ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund || fail "npm ci in $1"
    NO_COLOR=1 npm test -- "$2" ${3:+-t "$3"} --maxWorkers=2 2>&1 | tee "$fixture/out"
    [ "${PIPESTATUS[0]}" -eq 0 ] || fail "$2 is red"
    grep -Eq '^ +Tests +.*[1-9][0-9]* passed' "$fixture/out" || fail "no test of $2 ran"
}

# web NAME: one test of the web server's `server` tests
web() {
    cd "$fixture/ragon-rs/web" || fail "no web crate"
    cargo test -j 2 --test server "$1" 2>&1 | tee "$fixture/out"
    [ "${PIPESTATUS[0]}" -eq 0 ] || fail "$1 is red"
    grep -q '^test result: ok\. 1 passed' "$fixture/out" || fail "$1 did not run"
}

case "$issue" in
    4812) ui ui src/AppSend.test.tsx '#4812' ;;
    4813) ui ui src/askDownload.test.tsx; web ask_browser_download_requires_the_owner_and_a_file_in_that_question ;;
    4815) ui electron src/ask.test.ts '#4815' ;;
    4816) web ask_deadline_includes_sign_in_and_websocket_upgrade ;;
    4817) ui ui src/AskFiles.test.tsx '#4817' ;;
    4819) ui ui src/AppSend.test.tsx '#4819' ;;
    *) fail "no proof for issue $issue" ;;
esac
