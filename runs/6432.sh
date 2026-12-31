#!/usr/bin/env bash
# est_minutes=60 needs=none platform=linux scope=shared kit=none tools=cargo,python3,git,patch
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6432 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
# The suite binary of codex-core overflows the default stack of a test thread in a debug build.
export RUST_MIN_STACK=16777216
export_codex
(cd "$fixture/src" && patch -p1 --fuzz=0 -s < "$fixture/source/codex-tests/patches/0093-tests-rate-limit-retry-after.patch")
run_test() {
    local name=$1 log="$RUN_EVIDENCE/${1##*::}.log"
    shift
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="$fixture/target" cargo test "$@" "$name" -- --exact) 2>&1 | tee "$log" || return 1
    expect_cargo_pass "$log" "$name"
}
run_test api_bridge::tests::ordinary_429_honors_retry_after -p codex-api --lib || exit 1
run_test responses_retry::tests::transport_fallback_waits_for_the_server_advice -p codex-core --lib || exit 1
run_test suite::retry_after::rate_limit_is_retried_after_the_advised_wait -p codex-core --test all || exit 1
run_test suite::retry_after::rate_limit_that_is_not_retried_ends_the_turn -p codex-core --test all || exit 1
run_test suite::retry_after::rate_limit_with_no_retry_left_tells_the_wait -p codex-core --test all || exit 1
finish_run
