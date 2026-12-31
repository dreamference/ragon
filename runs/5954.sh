#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
# The tests set up a local forge and a checkout that is on main while its record names another branch.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5954 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
    chat_repos::tests::main_after_a_failed_save_and_rollback_keeps_a_commit_made_on_main \
    chat_repos::tests::main_after_a_checkout_of_main_by_hand_keeps_a_commit_made_on_main; do
    log="$RUN_EVIDENCE/${test_name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
        | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
