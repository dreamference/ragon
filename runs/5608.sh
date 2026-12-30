#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# covers: Diff, Apply and Discard use the checkout of a successful automation retry.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5608 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
rm ragon-rs/Cargo.toml
log="$RUN_EVIDENCE/cargo.log"
name=managed_retry_checkout_supports_diff_apply_and_discard
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    cargo test --manifest-path ragon-rs/automations-sched/Cargo.toml --test api "$name" -- --exact > "$log" 2>&1 ||
    { tail -n 40 "$log"; exit 1; }
tail -n 12 "$log"
grep -Fxq "test $name ... ok" "$log" || exit 1
finish_run
