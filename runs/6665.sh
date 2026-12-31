#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
# The tests use a local forge and check both refused and successful switches to main.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6665 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
    chat_repos::tests::main_from_the_phone_branch_refuses_to_drop_unpushed_commits \
    chat_repos::tests::main_from_the_phone_branch_accepts_equal_and_behind_local_main; do
    log="$RUN_EVIDENCE/${test_name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
        | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
