#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=bash,git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6598 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/browser/src/ext_tools/tests.rs" \
    "$RUN_CODEX_WORKSPACE/ragon/browser/src/ext_tools/tests.rs"
cd "$RUN_CODEX_WORKSPACE"
test_name=ext_tools::tests::a_dispatcher_panic_reaches_the_rig_caller
log="$RUN_EVIDENCE/6598-cargo.log"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-browser --lib -- --exact "$test_name" 2>&1 | tee "$log"
expect_cargo_pass "$log" "$test_name"
finish_run
