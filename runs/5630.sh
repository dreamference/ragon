#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5630 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_CODEX_WORKSPACE:-} ]]; then
    cd "$RUN_CODEX_WORKSPACE"
else
    export_codex
    cd "$fixture/src/codex-rs"
fi
cargo test --release -p ragon-launcher --lib -- \
    --exact code_index::tests::custom_release_install_finds_index_siblings |
    tee "$RUN_EVIDENCE/regression.log"
grep -Eq '^test result: ok\. 1 passed' "$RUN_EVIDENCE/regression.log"
finish_run
