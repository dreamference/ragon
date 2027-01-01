#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac
# The kit contains prebuilt browser test programs from the native release build.
# Use --keychain-fixture for the two macOS smoke cases with an isolated HOME.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5013 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ -n ${RUN_KIT:-} && -f $RUN_KIT/manifest.json ]] || block_run 'stage the native browser proof kit'
require_kit
case "$RUN_PLATFORM:$(uname -s)" in
    linux:Linux|mac:Darwin) ;;
    *) block_run 'the kit needs the matching native Linux or Mac platform' ;;
esac
[[ -x ${RUN_CHROMIUM:-} ]] || block_run 'set RUN_CHROMIUM to a real native Chromium executable'
smoke=$RUN_KIT/browser-proof/real_chromium_smoke
unit=$RUN_KIT/browser-proof/ragon_browser
[[ -x $smoke ]] || block_run 'stage the prebuilt browser smoke test executable'

mkdir -p "$fixture/home" "$fixture/config" "$fixture/cache"
export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config" XDG_CACHE_HOME="$fixture/cache"
export RAGON_REQUIRE_CHROME=1 RAGON_BROWSER_EXECUTABLE="$RUN_CHROMIUM"

run_case() {
    local program=$1 name=$2 log=$RUN_EVIDENCE/${2##*::}.log
    "$program" --exact "$name" --nocapture > "$log" 2>&1 || { tail -n 25 "$log"; return 1; }
    expect_cargo_pass "$log" "$name"
    printf 'PASS %s\n' "$name"
}

if [[ ${1:-} == --keychain-fixture ]]; then
    [[ $RUN_PLATFORM == mac ]] || block_run 'the keychain fixture proof requires native macOS'
    run_case "$smoke" real_chromium_gates_hold_over_the_devtools_pipe
    run_case "$smoke" the_air_gap_ends_a_real_chromium_that_no_call_is_using
    block_run 'keychain fixtures passed on macOS; the rest of the tracker acceptance is still required'
fi

[[ -x $unit ]] || block_run 'stage the prebuilt browser unit test executable'
run_case "$smoke" a_real_chromium_starts_with_its_background_traffic_off
run_case "$smoke" a_real_chromium_with_its_background_traffic_off_asks_for_no_host
run_case "$smoke" the_air_gap_ends_a_real_chromium_that_no_call_is_using
run_case "$unit" clean::tests::launch_refuses_a_writable_ancestor
run_case "$unit" clean::tests::background_suppression_is_opt_in_for_both_clean_modes
if [[ $RUN_PLATFORM == linux ]]; then
    run_case "$smoke" the_air_gap_keeps_a_real_contained_chromium_on_this_computer
    grep -Fq 'background suppression on, reused profile: launched and closed' \
        "$RUN_EVIDENCE/a_real_chromium_starts_with_its_background_traffic_off.log"
else
    run_case "$unit" clean::tests::the_air_gap_leaves_no_browser_on_a_mac_with_the_airgap_layers_on
fi

# The proxy smoke and launcher refusal are only part of the tracker acceptance.
block_run 'native smoke passed, full browser egress audit, managed Chrome and second-profile release evidence are still required'
