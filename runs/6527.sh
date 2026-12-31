#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,windows scope=platform-specific kit=none tools=cargo
# Windows Admin without a Python runner selects the launcher and reads a log.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6527 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
rm -- "$fixture/source/ragon-rs/Cargo.toml"
name=admin::runtime::native_runner_tests::windows_admin_selects_the_native_runner_and_reads_its_log
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" \
    "$name" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/6527.log"
if ! expect_cargo_pass "$RUN_EVIDENCE/6527.log" "$name"; then
    printf 'Expected exactly one passing case: %s\n' "$name" >&2
    exit 1
fi
finish_run
