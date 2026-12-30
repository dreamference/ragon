#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5625 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0030-tests-preserve-patch-line-endings.patch"
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
name=tools::handlers::apply_patch::tests::default_update_preserves_crlf
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-core --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
for name in tests::default_enabled_features_are_stable tests::under_development_features_are_disabled_by_default; do
    log="$RUN_EVIDENCE/${name#tests::}.log"
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-features --lib "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
