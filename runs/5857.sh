#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5857 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs
# The launcher manifest belongs to the patched workspace, which this standalone test does not use.
rm -f -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" native_admin_5857_ 2>&1 | tee "$RUN_EVIDENCE/native-admin.log"
grep -Eq '^test result: ok\. 2 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/native-admin.log"
finish_run
