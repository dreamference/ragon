#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6364 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0072-tests-apply-patch-fuzzy-context.patch"
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
name=file_update::tests::default_update_preserves_fuzzy_context_text
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-apply-patch --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
