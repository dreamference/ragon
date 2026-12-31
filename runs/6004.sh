#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,tar,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6004 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/profile ragon-rs/node-locator ragon-rs/safegit \
    | tar -xf - -C "$fixture"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
mkdir "$fixture/home"
export HOME="$fixture/home" USERPROFILE="$fixture/home"
cd "$fixture"
cargo test --manifest-path ragon-rs/profile/Cargo.toml --test profile_compare compare_withholds_speed_verdict_for_different_counted_output -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" compare_withholds_speed_verdict_for_different_counted_output
finish_run
