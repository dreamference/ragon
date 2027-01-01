#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: an admin key without the grant for an action, or for the list its value is looked up in, gets the same refusal and audit line for a paired node and an unknown one, before any node is looked up.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4403 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
cat >"$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
for test_name in \
    a_key_without_the_grant_is_answered_alike_for_a_paired_and_an_unknown_node \
    a_missing_grant_is_refused_before_any_node_is_looked_up \
    the_key_list_is_refused_before_any_node_is_looked_up \
    a_key_without_the_lists_grant_is_answered_alike_for_a_paired_and_an_unknown_node; do
    log=$RUN_EVIDENCE/${test_name##*::}.log
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --test admin "$test_name" -- --exact \
        | tee "$log"
    expect_cargo_pass "$log" "$test_name" || exit 1
done
finish_run
