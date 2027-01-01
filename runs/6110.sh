#!/usr/bin/env bash
# est_minutes=14 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6110 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache server started here would keep this run's temporary folder.
export RUSTC_WRAPPER=
names=(run_admits_manual_run_against_standalone_serve_without_ragon_web
    manual_run_requires_a_single_scheduler_admission
    run_takes_only_a_running_loop_for_a_scheduler
    run_leaves_no_request_while_automations_are_turned_off
    a_run_left_for_the_scheduler_starts_the_runner_once)
# Only Linux lets a test fill a port's queue of connections.
[ "$(uname -s)" != Linux ] || names+=(run_leaves_no_request_when_the_web_server_does_not_answer)
for name in "${names[@]}"; do
    log="$RUN_EVIDENCE/$name.log"
    sh "$RUN_REPO/ragon-rs/automations-cli/test.sh" --test cli "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
copy_source ragon-rs
# The launcher manifest is valid only inside the exported workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for name in a_waiting_run_request_is_seen_by_every_entry_point \
    run_requests_at_the_same_moment_are_admitted_once; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test api \
        "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
