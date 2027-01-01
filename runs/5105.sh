#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# A lock file that an uninstall removed between its opening and its locking is refused.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5105 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cp -R "$RUN_REPO/ragon-rs/"{update-rollback,watchdog} "$fixture/"
test=files::tests::taking_a_lock_refuses_a_replaced_file
cargo test --manifest-path "$fixture/update-rollback/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
