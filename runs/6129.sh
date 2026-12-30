#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6129 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=pair_telegram_on_unwritable_supervised_node_dir_does_not_silently_drop_missing_bridge_primary
log="$RUN_EVIDENCE/cargo.log"
cargo test --profile ci-test -p ragon-launcher --test auth_commands "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
