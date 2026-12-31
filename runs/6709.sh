#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# An ended conversation's extension window is closed even when a new one took its place, and a
# pairing started under a low file limit still serves its servers.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6709 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
for source in ext_broker turn; do
    cmp "$RUN_REPO/ragon-rs/browser/src/$source.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/$source.rs"
done
cd "$RUN_CODEX_WORKSPACE"
for test_name in \
    ext_broker::tests::an_evicted_conversation_still_loses_its_window \
    ext_broker::tests::a_pairing_started_with_a_low_file_limit_still_serves_its_servers ; do
    log=$RUN_EVIDENCE/${test_name##*::}.log
    cargo test --release -p ragon-browser --lib -- "$test_name" --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
