#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: a job index or request receipts that cannot be read is left as it is, the operation that needs it is refused, and a refused start leaves nothing behind.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4977 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
cat >"$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
for test_name in \
    admin::native_runner::tests::jobs_4977_an_unreadable_store_is_refused_and_left_as_it_is \
    admin::native_runner::tests::jobs_4977_a_start_that_cannot_be_written_down_leaves_nothing_behind \
    admin::native_runner::tests::jobs_4977_what_cannot_be_written_down_leaves_nothing_behind \
    admin::native_runner::tests::jobs_4977_a_receipt_that_stays_behind_is_completed_by_the_same_request \
    admin::native_runner::tests::jobs_4977_a_start_holds_the_index_from_its_check_to_its_row; do
    log=$RUN_EVIDENCE/${test_name##*::}.log
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
        | tee "$log"
    expect_cargo_pass "$log" "$test_name" || exit 1
done
finish_run
