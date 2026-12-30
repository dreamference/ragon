#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5770 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs ragon-web-rs
# The launcher's manifest needs the Codex workspace. These are standalone crates.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
check() {
    local manifest=$1 test=$2 name=$3
    cargo test --locked -j 8 --manifest-path "$fixture/source/$manifest" "$test" -- --exact \
        > "$RUN_EVIDENCE/$name.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/$name.log"; return 1; }
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$test"
}
check ragon-rs/search-service/Cargo.toml \
    core::gate::behaviour::proxy_authentication_does_not_suspend_provider_for_fifteen_minutes search-engine
check ragon-web-rs/Cargo.toml \
    backend::tests::searxng_distinguishes_a_portal_from_a_json_redirect searxng
check ragon-web-rs/Cargo.toml \
    search::tests::a_network_sign_in_reason_is_not_told_to_leave_search_alone searxng-hint
finish_run
