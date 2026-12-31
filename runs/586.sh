#!/usr/bin/env bash
# est_minutes=40 needs=none platform=mac scope=platform-specific kit=none tools=cargo,python3
# covers: `features.browser_airgap_layers` on a Mac whose administrator forces the browser's profile folder, with
# Google Chrome and the pinned Chrome for Testing: without the policy both start with their background traffic off
# and ask for no host; with it the launcher refuses before a browser starts and nothing is written to the folder.
# Not shown: #5393, #5396 and the full traffic audit (#5013).
# It writes to /Library/Managed Preferences: only on a Mac that is thrown away (RUN_DISPOSABLE_MAC=1), with sudo.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [[ ${RUN_DISPOSABLE_MAC:-} != 1 ]]; then
    echo 'TOOLS-MISSING disposable-mac'
    exit 75
fi
start_run 586 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_mac_session || exit 1
sudo -n true || exit 1
managed='/Library/Managed Preferences'
policies=()

reread_preferences() { # a failure means that there was no such process, and the next reader starts one
    sudo -n /usr/bin/killall cfprefsd || true
    sleep 2
}

cleanup_run() {
    local file rc=0
    for file in ${policies[@]+"${policies[@]}"}; do
        sudo -n rm -f -- "$file" || rc=1
    done
    reread_preferences
    return "$rc"
}

export_codex
crate=$fixture/src/codex-rs/ragon/browser
cp "$here/586_policy.rs" "$crate/tests/forced_policy.rs"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
(cd "$fixture/src/codex-rs" && cargo test --no-run -p ragon-browser --test real_chromium_smoke --test forced_policy \
    --message-format=json) > "$RUN_EVIDENCE/build.jsonl" 2> "$RUN_EVIDENCE/build.log" ||
    { tail -n 40 "$RUN_EVIDENCE/build.log"; exit 1; }
program() {
    python3 - "$RUN_EVIDENCE/build.jsonl" "$1" <<'PYTHON'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as lines:
    rows = [json.loads(line) for line in lines if line.startswith("{")]
found = [r["executable"] for r in rows if r.get("executable") and r["target"]["name"] == sys.argv[2]]
if len(found) != 1:
    sys.exit(f"expected one program for {sys.argv[2]}, found {found}")
print(found[0])
PYTHON
}
smoke=$(program real_chromium_smoke)
policy=$(program forced_policy)

# The browser that `ragon-admin browser install` brings, named by its place inside the application.
# The archive is fetched here: without a `ragon` to ask, the installer takes the computer as air-gapped. It
# checks the archive against its pin.
(cd "$RUN_REPO" && python3 - "$fixture" > "$RUN_EVIDENCE/browser-install.log" <<'PYTHON'
import subprocess
import sys
from pathlib import Path

from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

home, archive = Path(sys.argv[1]) / "browser-home", Path(sys.argv[1]) / "browser.zip"
home.mkdir(mode=0o700)
url = CleanBrowserInstaller.pin_for()["url"]
subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", archive, url], check=True)
if not CleanBrowserInstaller.install(archive=archive, codex_home=home):
    sys.exit("the pinned browser was not installed")
print(CleanBrowserInstaller.executable_path(codex_home=home))
PYTHON
) || { cat "$RUN_EVIDENCE/browser-install.log"; exit 1; }
testing=$(tail -n 1 "$RUN_EVIDENCE/browser-install.log")
chrome='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
browsers=("$chrome" "$testing")

run_case() { # LOG PROGRAM NAME
    local log=$RUN_EVIDENCE/$1.log
    "$2" --exact "$3" --nocapture > "$log" 2>&1 || { tail -n 25 "$log"; echo "FAIL $1"; return 1; }
    expect_cargo_pass "$log" "$3" || { echo "FAIL $1: the test did not run"; return 1; }
    echo "PASS $1"
}
failed=0
export RAGON_REQUIRE_CHROME=1
for number in 0 1; do
    export RAGON_BROWSER_EXECUTABLE="${browsers[$number]}" PROOF_BROWSER="${browsers[$number]}"
    test -x "$PROOF_BROWSER"
    "$PROOF_BROWSER" --version | tee "$RUN_EVIDENCE/browser-$number.txt"
    run_case "$number-no-policy" "$policy" without_the_policy_the_browser_opens_the_prepared_profile || failed=1
    for name in a_real_chromium_starts_with_its_background_traffic_off \
        a_real_chromium_with_its_background_traffic_off_asks_for_no_host; do
        run_case "$number-$name" "$smoke" "$name" || failed=1
    done
    # #5013's open question, for its record only: why does the first page time out? These cases give the browser
    # an empty HOME, where macOS finds no keychain.
    for variant in as-it-is mock-keychain own-home; do
        wrapper=$fixture/$number-$variant.sh browser_log=$RUN_EVIDENCE/$number-$variant-browser.txt
        words='' environment=''
        [[ $variant != mock-keychain ]] || words=--use-mock-keychain
        [[ $variant != own-home ]] || environment="export HOME='$HOME';"
        printf "#!/bin/sh\n%s exec '%s' --enable-logging=stderr %s \"\$@\" 2>>'%s'\n" \
            "$environment" "$PROOF_BROWSER" "$words" "$browser_log" > "$wrapper"
        chmod 700 "$wrapper"
        for name in the_air_gap_ends_a_real_chromium_that_no_call_is_using \
            real_chromium_gates_hold_over_the_devtools_pipe; do
            said=passed
            RAGON_BROWSER_EXECUTABLE=$wrapper run_case "$number-$variant-$name" "$smoke" "$name" || said='failed (no part of this verdict)'
            echo "OBSERVED #5013 browser $number $variant $name: $said"
        done
    done
done

for number in 0 1; do
    export PROOF_BROWSER="${browsers[$number]}" PROOF_POLICY_FOLDER="$fixture/policy-$number"
    mkdir -m 700 "$PROOF_POLICY_FOLDER"
    domain=$(/usr/bin/defaults read "${PROOF_BROWSER%/MacOS/*}/Info" CFBundleIdentifier)
    file="$managed/$domain.plist"
    if sudo -n test -e "$file"; then
        echo "this Mac has a policy for $domain already"
        exit 1
    fi
    policies+=("$file")
    python3 -c 'import plistlib, sys; sys.stdout.buffer.write(plistlib.dumps({"UserDataDir": sys.argv[1]}))' \
        "$PROOF_POLICY_FOLDER" > "$fixture/policy.plist"
    sudo -n mkdir -p "$managed"
    sudo -n install -o root -g wheel -m 644 "$fixture/policy.plist" "$file"
    reread_preferences
    echo "$domain: UserDataDir forced to $(/usr/bin/defaults read "${file%.plist}" UserDataDir)"
    run_case "$number-policy" "$policy" a_forced_profile_folder_is_refused_before_the_browser_starts || failed=1
    grep 'refused after' "$RUN_EVIDENCE/$number-policy.log" || true
    sudo -n rm -f -- "$file"
    reread_preferences
    run_case "$number-policy-removed" "$policy" without_the_policy_the_browser_opens_the_prepared_profile || failed=1
done
[[ $failed == 0 ]] || exit 1
finish_run
