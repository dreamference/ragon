#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: a job index or request receipts that cannot be read is left as it is, the operation that needs it is refused, a refused start leaves nothing behind, and a request is told of a job only once it has its row.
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
    admin::native_runner::tests::jobs_4977_a_start_holds_the_index_from_its_check_to_its_row \
    admin::native_runner::tests::jobs_4977_a_duplicate_start_is_told_of_no_job_before_its_row \
    admin::native_runner::tests::jobs_4977_a_start_cut_off_before_its_row_is_started_by_the_same_request \
    admin::native_runner::tests::jobs_4977_a_start_never_takes_the_place_of_a_job_that_ran \
    admin::native_runner::tests::jobs_4977_a_receipt_still_names_a_job_that_ran_without_its_row \
    admin::native_runner::tests::jobs_4977_a_status_from_an_unreadable_index_is_refused; do
    log=$RUN_EVIDENCE/${test_name##*::}.log
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
        | tee "$log"
    expect_cargo_pass "$log" "$test_name" || exit 1
done
finish_run
