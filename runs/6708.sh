#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# A browser click that waits for a slow approval returns the page it navigated to.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6708 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
for source in act_tools read_tools; do
    cmp "$RUN_REPO/ragon-rs/browser/src/$source.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/$source.rs"
done
cd "$RUN_CODEX_WORKSPACE"
for test_name in \
    act_tools::tests::a_slow_approval_does_not_use_up_the_settle_time \
    act_tools::tests::a_slow_approval_of_a_redirect_hop_does_not_use_up_the_settle_time ; do
    log=$RUN_EVIDENCE/${test_name##*::}.log
    cargo test --release -p ragon-browser --lib -- "$test_name" --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
