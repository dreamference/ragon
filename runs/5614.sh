#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# covers: An interruption during automation setup leaves the linked checkout recorded.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5614 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
rm ragon-rs/Cargo.toml
log="$RUN_EVIDENCE/cargo.log"
name=interrupted_start_keeps_checkout_discoverable
export AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    cargo test --manifest-path ragon-rs/automations-runner/Cargo.toml --test runner "$name" -- --exact > "$log" 2>&1 ||
    { tail -n 40 "$log"; exit 1; }
tail -n 12 "$log"
grep -Fxq "test $name ... ok" "$log" || exit 1
finish_run
