#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6939 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
for name in pair_matrix_gives_the_supervised_bridge_its_primary \
    pair_matrix_prints_no_code_the_supervised_bridge_cannot_redeem; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --profile ci-test -p ragon-launcher --test auth_commands "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
finish_run
