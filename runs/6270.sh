#!/bin/bash
# est_minutes=8 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6270 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=act_tools::tests::aria_multiselect_ends_with_exactly_the_asked_options
log="$RUN_EVIDENCE/aria-multiselect.log"
cargo test -p ragon-browser --lib "$name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
