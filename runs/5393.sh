#!/usr/bin/env bash
# Tracker #5393. A forced profile folder is found through a link to the browser and before a script.
# est_minutes=10 needs=none platform=mac scope=platform-specific kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5393 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
for name in a_forced_profile_folder_is_found_through_a_link_to_the_browser \
    a_script_is_refused_when_any_known_browser_has_a_forced_profile_folder; do
    test=managed_mac::tests::$name
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
        -p ragon-browser --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/browser-5393-$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/browser-5393-$name.log" "$test" || exit 1
done
finish_run
