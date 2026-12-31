#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=cargo,npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6333 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron ragon-rs contracts

cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
report="$RUN_EVIDENCE/vitest.json"
npm test -- src/app-protocol.test.ts --reporter=json --outputFile="$report"
expect_vitest_passes "$report" 3

cd "$fixture/source"
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=sidecars::tests::mac_sidecar_image_is_served_with_an_empty_local_store
cargo test --manifest-path ragon-rs/web/Cargo.toml --lib -j "${CARGO_BUILD_JOBS:-4}" \
    "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test_name"
finish_run
