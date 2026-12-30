#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark kit=none scope=shared tools=cargo
# The integration test starts a verified loopback peer, stops it, and opens a fresh primary.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6060 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts specs .github
# The launcher manifest requires the parent Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
name=offline_uncached_owner_preserves_local_index
log="$RUN_EVIDENCE/test.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --manifest-path ragon-rs/web/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" \
    --test automations_primary -- --exact "$name" 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
