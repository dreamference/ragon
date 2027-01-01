#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
# Tracker #7017: a ragon web that takes the air-gap question and never answers does not stop the running Signal bridge.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7017 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
# The signal crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"

check() {
    local log="$RUN_EVIDENCE/$1.log" name=$2
    shift 2
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/signal/Cargo.toml" \
        "$@" "$name" -- --exact > "$log" 2>&1 || { tail -n 30 "$log"; return 1; }
    expect_cargo_pass "$log" "$name"
}

check questions serve::tests::the_loops_questions_to_a_web_that_never_answers_are_given_up --lib
check bridge a_bridge_goes_on_and_stops_while_its_web_holds_the_air_gap_question --test daemon
finish_run
