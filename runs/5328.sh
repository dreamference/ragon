#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: the Format step of the rust-lint job for ragon-web-rs, and that the launcher's node locator is still its exact copy.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5328 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cmp "$RUN_REPO/ragon-rs/node-locator/src/lib.rs" "$RUN_REPO/ragon-web-rs/src/node_locator.rs"
copy_source ragon-web-rs
cd "$fixture/source/ragon-web-rs"
# The toolchain of .github/workflows/rust-lint.yml.
RUSTUP_TOOLCHAIN=1.95.0 cargo fmt --check 2>&1 | tee "$RUN_EVIDENCE/format.log"
finish_run
