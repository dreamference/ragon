#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4707 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [ -z "${RUN_CODEX_WORKSPACE:-}" ]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/update.rs" ragon/src/update.rs
test=update::tests::a_legacy_custom_install_warns_when_its_version_stays_stale
cargo test --release -p ragon-launcher --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/update.log"
expect_cargo_pass "$RUN_EVIDENCE/update.log" "$test"
finish_run
