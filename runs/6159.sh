#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# A Ragon home folder that is a link is refused with the reason and the setting that helps.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6159 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
for source in origins; do
    cmp "$RUN_REPO/ragon-rs/browser/src/$source.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/$source.rs"
done
cd "$RUN_CODEX_WORKSPACE"
tests=(
    origins::tests::a_linked_home_is_refused_with_the_reason_and_the_setting_that_helps
)
cargo test --release -p ragon-browser --lib -- "${tests[@]}" --exact 2>&1 | tee "$RUN_EVIDENCE/browser.log"
for test_name in "${tests[@]}"; do
    grep -Fqx "test $test_name ... ok" "$RUN_EVIDENCE/browser.log"
done
finish_run
