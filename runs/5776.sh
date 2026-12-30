#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# The app-server queue event drives a Signal bridge and its progress clock.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5776 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference
cd "$fixture/source"
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
run_tests() {  # CRATE TARGET NAME...: each named test must have run and passed.
    local crate=$1 target=$2 name
    shift 2
    # shellcheck disable=SC2086
    cargo test --manifest-path "ragon-rs/$crate/Cargo.toml" $target -- --exact "$@" | tee "$RUN_EVIDENCE/$crate.log"
    for name; do grep -Fq "test $name ... ok" "$RUN_EVIDENCE/$crate.log"; done
}
run_tests signal "--lib" \
    bridge::tests::messages_delivery_shows_the_queue_position_once \
    bridge::tests::a_queued_final_turn_keeps_its_time
run_tests chat "--test hub" \
    a_queued_turn_tells_its_place_once \
    queued_final_summary_reports_place_and_keeps_budget
finish_run
