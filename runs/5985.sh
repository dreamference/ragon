#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,tar,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5985 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-web-rs ragon-rs | tar -xf - -C "$fixture"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
mkdir "$fixture/home"
export HOME="$fixture/home" USERPROFILE="$fixture/home"
unset DREAMFERENCE_CONFIG_PATH DREAMFERENCE_SEARXNG_URL
cd "$fixture"
# The launcher's manifest there belongs to the Codex workspace; with it, cargo refuses these crates.
rm ragon-rs/Cargo.toml

# proof LOG MANIFEST TARGET... : one named test must run and pass.
proof() {
    local log=$1 manifest=$2
    shift 2
    cargo test --locked --manifest-path "$manifest" "$@" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$log"
    grep -q 'test result: ok. 1 passed;' "$RUN_EVIDENCE/$log"
}
proof category.log ragon-rs/search-service/Cargo.toml --lib \
    core::service::tests::a_recognized_category_without_an_enabled_engine_is_unavailable
proof disabled.log ragon-rs/search-service/Cargo.toml --test disabled_engines \
    naming_only_disabled_engines_is_unavailable
proof client.log ragon-web-rs/Cargo.toml --test commands \
    search_does_not_tell_a_category_without_an_engine_as_an_outage
finish_run
