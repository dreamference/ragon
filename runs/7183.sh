#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7183 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=tests::needs_model_reads_no_flag_after_the_separator
log="$RUN_EVIDENCE/launcher.log"
cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$log"
grep -Fxq "test $name ... ok" "$log"
finish_run
