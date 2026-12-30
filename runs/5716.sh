#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5716 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
for patch in "$RUN_REPO"/codex-tests/patches/*.patch; do
    git -C "$fixture/src" apply "$patch"
done
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
name=file_update::tests::first_line_edit_preserves_utf8_bom
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-apply-patch --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
