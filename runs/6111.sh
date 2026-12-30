#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark kit=none scope=shared tools=cargo
# The CLI test makes a private binding and CA and serves its fixture on loopback.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6111 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts specs .github
# The launcher manifest requires the parent Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
name=automations_use_the_bound_primary_and_explain_missing_web_pairing
log="$RUN_EVIDENCE/test.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --manifest-path ragon-rs/automations-cli/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" \
    --test cli -- --exact "$name" 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
