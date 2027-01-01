#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6969 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/auth/commands.rs" ragon/src/auth/commands.rs
cmp "$RUN_REPO/ragon-rs/tests/auth_commands.rs" ragon/tests/auth_commands.rs
name=test_the_status_of_a_node_without_accounts_does_not_ask_for_a_sign_in
log="$RUN_EVIDENCE/auth-status.log"
cargo test --profile ci-test -p ragon-launcher -j "${CARGO_BUILD_JOBS:-4}" --test auth_commands -- "$name" --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
