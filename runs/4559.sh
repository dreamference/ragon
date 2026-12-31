#!/usr/bin/env bash
# Messages from the bridges: cuts between whole characters (#4229), the card after a restart (#4230), pairing tries (#2627).
# est_minutes=25 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-4559}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4559 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts vectors tests || exit 1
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

run_case signal-4230 signal "--test daemon" bug_4230_the_first_card_after_a_restart_is_answered_by_its_code
run_case signal-4229-prompt signal "--lib" automation_tool::tests::bug_4229_a_long_prompt_is_not_cut_inside_an_emoji
run_case signal-4229-night signal "--lib" bridge::tests::bug_4229_a_long_night_task_is_not_cut_inside_an_emoji
run_case web-4229 web "--lib" automation_tool::radix_plus_tests::bug_4229_a_long_prompt_is_not_cut_inside_an_emoji
run_case tg-2627-refused chat "--test telegram" a_refused_service_key_is_not_a_wrong_telegram_code
run_case tg-2627-lock chat "--test telegram" ten_wrong_codes_lock_telegram_pairing
run_case dc-2627-refused chat "--test discord" a_refused_service_key_is_not_a_wrong_discord_code
run_case dc-2627-lock chat "--test discord" ten_wrong_codes_lock_discord_pairing
finish_run
