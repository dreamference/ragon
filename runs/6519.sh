#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6519 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/auth/commands.rs" ragon/src/auth/commands.rs
cmp "$RUN_REPO/ragon-rs/tests/auth_commands.rs" ragon/tests/auth_commands.rs
test_name=logout_says_how_to_pair_sync_again
log="$RUN_EVIDENCE/cargo.log"
cargo test --profile ci-test -p ragon-launcher --test auth_commands "$test_name" -- --exact \
    | tee "$log"
expect_cargo_pass "$log" "$test_name"
finish_run
