#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=git,cargo
# The browser test creates a dead socket in a private temporary directory.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6954 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/browser/src/ext_broker.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/ext_broker.rs"
contract=contracts/ragon-rs-automations/v1/browser-denial-result.json
cmp "$RUN_REPO/$contract" "$RUN_CODEX_WORKSPACE/$contract"
test_name=ext_broker::tests::a_dead_socket_inherited_across_a_fork_is_still_stale_and_replaced
cargo test --manifest-path "$RUN_CODEX_WORKSPACE/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-browser --lib "$test_name" -- --exact \
    | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
