#!/usr/bin/env bash
# Replay editor outcomes through the #3965 receipt gate without a GUI or downloads.
set -euo pipefail

test_dir=$(cd "$(dirname "$0")" && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export RUN_REPO="$scratch/repo" RUN_PLATFORM=mac RUN_ISSUE=3965
export RUN_HEAD=0123456789012345678901234567890123456789
mkdir -p "$RUN_REPO/runs"
cp "$test_dir/common.bash" "$RUN_REPO/runs/"

# Stub provisioning and editor invocations, retaining the real script, matcher and receipt trap.
cat >> "$RUN_REPO/runs/common.bash" <<'STUBS'

copy_source() { mkdir -p "$fixture/source/desktop/ui" "$fixture/source/ide/vscode"; }
install_js() { :; }
npm() { :; }
expect_vitest_passes() { :; }
require_mac_session() { :; }
curl() { :; }
shasum() { cat >/dev/null; }
ditto() {
    local launcher="$fixture/editor/Visual Studio Code.app/Contents/MacOS/Electron"
    mkdir -p "$(dirname "$launcher")"
    touch "$launcher"
    chmod +x "$launcher"
}
node() {
    if [[ $1 == - ]]; then
        cat >/dev/null
        touch "$fixture/red"
    elif [[ ! -f $fixture/red ]]; then
        printf '%s\n' "the diffs' title bar passed in VS Code"
    else
        printf '%s\n' "$RED_LOG"
        return "$RED_STATUS"
    fi
}
STUBS

failed=0
check_receipt() {
    local name=$1 expected=$2 status=$3 log=$4 rc=0 expected_rc=0
    local output="$scratch/$name.log"
    if [[ $expected == FAIL ]]; then expected_rc=1; fi
    RUN_EVIDENCE="$scratch/$name" RED_STATUS="$status" RED_LOG="$log" \
        "$BASH" "$test_dir/3965.sh" >"$output" 2>&1 || rc=$?
    if [[ $rc != "$expected_rc" ]] ||
        [[ $(tail -n 1 "$output") != "RUN-RESULT issue=3965 result=$expected platform=mac head=$RUN_HEAD needs=screen" ]]; then
        printf '%s\n' "$name: expected $expected with exit $expected_rc, got exit $rc" >&2
        tail -n 5 "$output" >&2
        failed=1
    fi
}

ambiguity='AssertionError [ERR_ASSERTION]: a press that could be for either diff answers nothing'
check_receipt ambiguous_press PASS 1 "$ambiguity"
check_receipt routing_assertion PASS 1 'AssertionError [ERR_ASSERTION]: the button above the left diff answers the left request'
check_receipt editor_startup_failure FAIL 1 'Error: the extension host exited before running the suite'
check_receipt incidental_text FAIL 1 "Error: could not read fixture containing $ambiguity"
check_receipt unexpectedly_green FAIL 0 "$ambiguity"
[[ $failed == 0 ]]
