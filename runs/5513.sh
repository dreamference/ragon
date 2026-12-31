#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=python3,cargo,git
# covers: node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5513 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
test_name=node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver
log="$RUN_EVIDENCE/test.log"
(cd "$fixture/src/codex-rs" &&
    cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$test_name" -- --exact) > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
finish_run
