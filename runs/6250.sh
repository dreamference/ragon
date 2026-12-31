#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6250 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
git -C "$fixture/src" apply --include='codex-rs/apply-patch/*' \
    "$RUN_REPO/codex-tests/patches/0014-tests-move-to-the-same-file.patch"
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
name=tests::two_moves_to_hard_linked_targets_are_refused
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-same-file --lib "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/check.log"
expect_cargo_pass "$RUN_EVIDENCE/check.log" "$name" || exit 1
name=suite::same_file::moves_onto_two_hard_links_of_one_file_change_nothing
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-apply-patch --test all "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/patch.log"
expect_cargo_pass "$RUN_EVIDENCE/patch.log" "$name" || exit 1
finish_run
