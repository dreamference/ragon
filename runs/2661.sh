#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-2661}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-2661-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 2661 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs contracts
rm -f "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target"
jobs=(-j "${CARGO_BUILD_JOBS:-4}")
while read -r crate test_file test_name; do
    log="$RUN_EVIDENCE/$test_name.log"
    cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/$crate/Cargo.toml" --test "$test_file" "$test_name" -- --exact > "$log" 2>&1 ||
        { tail -n 30 "$log"; exit 1; }
    expect_cargo_pass "$log" "$test_name"
done <<'TESTS'
automations-sched api a_run_now_is_refused_while_the_scheduler_cannot_take_its_lock
automations-sched api a_standby_takes_a_run_now_and_runs_it_after_the_handover
automations-sched api a_standby_refuses_run_now_if_the_lock_becomes_unusable
automations-cli cli on_windows_add_and_resume_say_that_nothing_runs_until_a_scheduler_runs
automations-cli cli on_windows_nothing_is_imported_while_no_scheduler_runs
TESTS
finish_run
