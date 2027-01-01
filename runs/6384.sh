#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6384 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache server started here would keep this run's temporary folder.
export RUSTC_WRAPPER=
copy_source ragon-rs
# The launcher manifest is valid only inside the exported workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for name in local_automation_survives_first_node_identity \
    the_first_identity_takes_over_once_and_only_from_a_stopped_scheduler \
    a_change_made_while_the_first_identity_takes_over_is_kept \
    a_writer_from_before_the_first_identity_does_not_give_the_automation_back \
    an_automation_that_could_not_be_read_is_taken_over_at_a_later_start \
    a_name_set_for_one_start_is_not_the_first_identity; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test api \
        "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
