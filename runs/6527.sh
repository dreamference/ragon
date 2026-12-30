#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=platform-specific kit=none tools=cargo
# covers: Windows Admin without a Python runner starts the native worker and reads a log.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6527 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
rm -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" \
    admin::runtime::tests::windows_admin_mode_starts_the_native_runner -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/6527.log"
expect_cargo_pass "$RUN_EVIDENCE/6527.log" admin::runtime::tests::windows_admin_mode_starts_the_native_runner
finish_run
