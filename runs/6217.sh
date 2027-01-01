#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared tools=cargo
# covers: Signal stop replies, withheld turns and failed turn starts.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6217}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6217 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in "$fixture"/source/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$fixture/source/ragon-rs/Cargo.toml"
cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/Cargo.lock"
cd "$fixture/source/ragon-rs"
test=a_refused_stop_says_so_and_never_says_stopped
CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-signal --test daemon -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
for name in only_the_owners_interrupt_reply_answers_the_stop \
    interrupt_refusals_do_not_resume_a_withheld_stream \
    an_interrupted_start_error_is_reported_as_a_failure \
    a_stop_dropped_with_its_turn_is_not_told_with_the_next_one \
    a_late_success_for_a_finished_turn_does_not_answer_the_next_stop \
    a_late_refusal_for_a_finished_turn_does_not_clear_the_next_stop \
    a_turn_that_ends_by_itself_before_the_interrupt_is_answered_is_not_called_stopped \
    a_turn_stopped_by_the_owner_and_then_the_air_gap_is_not_delivered_as_finished \
    a_turn_the_air_gap_stopped_stays_unrelayed_after_the_gap_clears; do
    test=bridge::tests::$name
    CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
        -p ragon-signal --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/cargo-$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/cargo-$name.log" "$test"
done
test=agent::tests::a_failure_that_reads_interrupted_is_not_an_interrupted_turn
CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-signal --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/cargo-failed-turn.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-failed-turn.log" "$test"
finish_run
