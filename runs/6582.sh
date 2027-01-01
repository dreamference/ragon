#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6582
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6582 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [ -z "${RUN_CODEX_WORKSPACE:-}" ]; then
    export_codex
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi

cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/auth/pin.rs" ragon/src/auth/pin.rs
test=auth::pin::bundle_tests::missing_certutil_notice_uses_one_full_stop
cargo test --release -p ragon-launcher --lib "$test" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$test"
finish_run
