#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# An approved browser action follows a slow document redirect through the existing origin checks.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6136 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
for source in act_tools read_tools; do
    cmp "$RUN_REPO/ragon-rs/browser/src/$source.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/$source.rs"
done
cd "$RUN_CODEX_WORKSPACE"
test_name=act_tools::tests::an_approved_post_follows_a_slow_document_redirect
cargo test --release -p ragon-browser --lib -- "$test_name" --exact 2>&1 | tee "$RUN_EVIDENCE/browser.log"
grep -Fqx "test $test_name ... ok" "$RUN_EVIDENCE/browser.log"
finish_run
