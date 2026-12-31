#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
# Undo retains version-before when VERSION cannot be rewritten, and delegated PUT keeps folder ownership.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6308 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux || $(uname -s) == Darwin ]] && [[ ${EUID:-$(id -u)} != 0 ]] || exit 1
copy_source ragon-rs/update-rollback ragon-rs/watchdog/src || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
manifest=$fixture/source/ragon-rs/update-rollback/Cargo.toml
undo_case=a_failed_give_back_keeps_the_saved_version
put_case=version_file::tests::a_delegated_version_writer_can_keep_its_own_ownership
cargo test --locked --manifest-path "$manifest" --test version_file "$undo_case" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/version-file.log"
expect_cargo_pass "$RUN_EVIDENCE/version-file.log" "$undo_case"
cargo test --locked --manifest-path "$manifest" --lib "$put_case" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/version-lib.log"
expect_cargo_pass "$RUN_EVIDENCE/version-lib.log" "$put_case"
finish_run
