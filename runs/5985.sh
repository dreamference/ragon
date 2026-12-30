#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,tar,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5985 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/search-service ragon-rs/airgapped \
    | tar -xf - -C "$fixture"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
mkdir "$fixture/home"
export HOME="$fixture/home" USERPROFILE="$fixture/home"
unset DREAMFERENCE_CONFIG_PATH
cd "$fixture"
cargo test --locked --manifest-path ragon-rs/search-service/Cargo.toml --lib \
    core::service::tests::a_recognized_category_without_an_enabled_engine_is_unavailable -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
grep -q 'test result: ok. 1 passed;' "$RUN_EVIDENCE/cargo.log"
finish_run
