#!/usr/bin/env bash
# The messenger package (#4957): set-up without a signed-in user (#1147), an older Matrix direct chat (#2676), a bridge approval of an ended command (#4340), two pages (#1064).
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-4957}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4957 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts vectors docs tests || exit 1
rm -f "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target} CARGO_INCREMENTAL=0
jobs=${JOBS:-${CARGO_BUILD_JOBS:-4}}

run_case() {
    local slug=$1 crate=$2 target=$3 name=$4
    local log="$RUN_EVIDENCE/$slug.log"
    cargo test -j "$jobs" --manifest-path "$fixture/source/ragon-rs/$crate/Cargo.toml" \
        $target "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
}

run_case signal-1147 signal "--lib" setup::tests::bug_1147_setup_stops_before_linking_when_nobody_is_signed_in
run_case matrix-2676 chat "--test matrix" bug_2676_an_older_direct_chat_that_somebody_left_is_not_given_to_the_one_allowed_person
run_case web-4340 web "--test server" a_bridge_accepts_a_command_only_while_it_waits_to_run
(cd "$fixture/source" && python3 -I -c 'import runpy; runpy.run_path("tests/test_docs_messengers_pairing.py")["test_the_pages_name_the_matrix_pairing_and_signal_groups"]()')
finish_run
