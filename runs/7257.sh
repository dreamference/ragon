#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7257 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
log="$RUN_EVIDENCE/launcher.log"
cargo test --release -p ragon-launcher --lib does_not_skip_ 2>&1 | tee "$log"
grep -Fxq 'test tests::literal_help_does_not_skip_cloud_preparation ... ok' "$log"
grep -Fxq 'test tests::literal_version_does_not_skip_executor_preparation ... ok' "$log"
grep -Fxq 'test exec_server::tests::literal_help_does_not_skip_the_remote_refusal ... ok' "$log"
finish_run
