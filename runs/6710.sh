#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6710 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# The launcher manifest belongs to the exported Codex workspace.
cp -R "$RUN_REPO/ragon-rs" "$fixture/ragon-rs"
rm -f -- "$fixture/ragon-rs/Cargo.toml"
cd "$fixture/ragon-rs/supervisor"
cargo test --test advisor_stage \
    caller_disconnect_cancels_only_its_question -- --exact \
    > "$RUN_EVIDENCE/advisor-stage-cancel.log" 2>&1 || {
    tail -n 25 "$RUN_EVIDENCE/advisor-stage-cancel.log"
    exit 1
}
finish_run
