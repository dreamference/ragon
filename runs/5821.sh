#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5821 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    export_codex || exit 1
    workspace=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/src/compat_print.rs" "$workspace/ragon/src/compat_print.rs"
cd "$workspace"
name=compat_print::tests::stream_max_turns_suppresses_over_limit_assistant_event
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
