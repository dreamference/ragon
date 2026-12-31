#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5600 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_CODEX_WORKSPACE:-} ]]; then
    cd "$RUN_CODEX_WORKSPACE"
else
    export_codex
    cd "$fixture/src/codex-rs"
fi
git apply -p2 "$RUN_REPO/codex-tests/patches/0030-tests-tui-ragon-branding.patch"
cleanup_run() {
    git apply -p2 --reverse "$RUN_REPO/codex-tests/patches/0030-tests-tui-ragon-branding.patch"
}
cargo test --release -p codex-tui -p ragon-launcher --lib -- bug_5600 exec_history_cell_wraps_with_two_space_indent |
    tee "$RUN_EVIDENCE/regression.log"
grep -Eq '^test result: ok\. 3 passed' "$RUN_EVIDENCE/regression.log"
grep -Eq '^test result: ok\. 1 passed' "$RUN_EVIDENCE/regression.log"
finish_run
