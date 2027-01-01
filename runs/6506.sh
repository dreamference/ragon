#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6506 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/lib.rs" ragon/src/lib.rs
test=tests::startup_explains_how_to_use_a_read_only_config
cargo test --release -p ragon-launcher --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/startup-read-only.log"
expect_cargo_pass "$RUN_EVIDENCE/startup-read-only.log" "$test"
finish_run
