#!/usr/bin/env bash
# Tracker #5396. A browser in another profile is refused with the air-gap layers off.
# est_minutes=10 needs=none platform=mac scope=platform-specific kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5396 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
test=clean::tests::a_browser_in_another_profile_is_refused_with_the_airgap_layers_off
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/browser-5396.log"
expect_cargo_pass "$RUN_EVIDENCE/browser-5396.log" "$test" || exit 1
finish_run
