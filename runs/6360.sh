#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6360 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0071-tests-apply-patch-sandbox-retry.patch"
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
name=tools::runtimes::apply_patch::tests::sandbox_retry_does_not_repeat_committed_hunk
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-core --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
