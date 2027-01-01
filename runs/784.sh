#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# covers: Hosted Linux job whose Chromium runs in its own sandbox: startup, background traffic off, lifecycle, containment.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 784 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
printf '%s\n' 'Not shown: launch and refusal on a Mac, branded Chrome under a managed policy, the full background-traffic audit, the release note and the documentation of the key (#5013).'
smoke=ragon-rs/browser/tests/real_chromium_smoke.rs
step='.github/workflows/release-build.yml#ragon-crates#Test every ragon-rs crate'
# One step downloads the browser, the other tests every crate: a red one is no verdict on this issue.
check_release_build_ci b3a2dcdc7df3bcf2cde36fe081c24ba4eac31613 \
    'build / ragon-crates|~Install Chromium for the release tests|~Test every ragon-rs crate' \
    --source "$step|RAGON_REQUIRE_CHROME: \"1\"" "$step| -p ragon-browser " \
    "$smoke|fn a_real_chromium_starts_with_its_background_traffic_off()" \
    "$smoke|fn a_real_chromium_with_its_background_traffic_off_asks_for_no_host()" \
    "$smoke|fn the_air_gap_ends_a_real_chromium_that_no_call_is_using()" \
    "$smoke|fn the_air_gap_keeps_a_real_contained_chromium_on_this_computer()" || exit 1
finish_run
