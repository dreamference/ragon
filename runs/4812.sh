#!/usr/bin/env bash
# Proof for Ask prompt recall, attachment retries, incomplete listings, the CLI
# deadline, Windows web folder mappings, and confined browser downloads.
# est_minutes=20
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
result=FAIL
temp=
finish() {
    if [[ -n "$temp" ]]; then rm -rf -- "$temp"; fi
    printf 'RUN-RESULT issue=4812 result=%s platform=%s-%s head=%s needs=none\n' "$result" "$(uname -s)" "$(uname -m)" "$head"
    trap - EXIT
    if [[ "$result" = PASS ]]; then exit 0; else exit 1; fi
}
trap finish EXIT
set -eo pipefail

mode=${1:-all}
case "$mode" in all|ui|rust) ;; *) exit 1 ;; esac
fixture=${RAGON_ASK_PROOF_ROOT:-}
if [[ -z "$fixture" ]]; then
    temp=$(mktemp -d)
    fixture=$temp
    git archive "$head" desktop ragon-rs | tar -xf - -C "$fixture"
fi

ui() (
    cd "$fixture/desktop/ui"
    if [[ ! -x node_modules/.bin/vitest ]]; then npm ci --no-audit --no-fund; fi
    npm test -- src/AppSend.test.tsx src/AskFiles.test.tsx -t '#481[279]' --maxWorkers=2
    cd "$fixture/desktop/electron"
    if [[ ! -x node_modules/.bin/vitest ]]; then ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --no-audit --no-fund; fi
    npm test -- src/ask.test.ts -t '#4815' --maxWorkers=2
)

rust() (
    cd "$fixture/ragon-rs/web"
    cargo test -j 2 --test server ask_deadline_includes_sign_in_and_websocket_upgrade
    cargo test -j 2 --test server ask_browser_download_requires_the_owner_and_a_file_in_that_question
)

if [[ "$mode" != rust ]]; then ui; fi
if [[ "$mode" != ui ]]; then rust; fi
result=PASS
