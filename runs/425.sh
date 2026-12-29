#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# covers: both chat bridges answer an unnamed member of an allowed group on the answers-only link (GR-9), with accounts on too, and no Bot API reply is read past its size limit.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 425 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# The whole bridge runs against a real `ragon web`, with stand-ins for the model's server and Telegram.
copy_source ragon-rs contracts dreamference
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
links=(
    the_running_bridge_answers_an_unnamed_group_member_on_the_answers_only_link
    the_supervised_telegram_bridge_answers_an_unnamed_group_member_on_the_answers_only_link
    the_answers_link_reports_its_lost_connection_and_not_its_sign_in
    a_pending_group_answer_outlives_the_first_connection_of_an_accounts_link
)
replies=(
    an_endless_bot_api_reply_is_refused_at_the_size_limit
    a_batch_of_more_than_a_hundred_updates_is_refused
)
cd "$fixture/source/ragon-rs"
# run LOG TEST_FILE NAME...: exactly these tests of the file, each of which must pass.
run() {
    local log="$RUN_EVIDENCE/$1.log" file=$1 name
    shift
    cargo test --manifest-path chat/Cargo.toml --test "$file" -- --exact "$@" > "$log" 2>&1 || {
        tail -n 30 "$log"
        exit 1
    }
    for name in "$@"; do
        grep -Fxq "test $name ... ok" "$log" || exit 1
    done
    tail -n 4 "$log"
}
run link "${links[@]}"
run groups only_the_loss_of_the_answers_link_cuts_off_an_unnamed_members_answer \
    a_connection_resumes_and_recovers_only_that_links_threads
run telegram "${replies[@]}"
# A one-shot answer leaves no subscription behind (a unit test: the record is private).
log="$RUN_EVIDENCE/unit.log"
unit=hub::tests::bug_425_an_answers_only_turn_leaves_no_subscription
cargo test --manifest-path chat/Cargo.toml --lib -- --exact "$unit" > "$log" 2>&1 || {
    tail -n 30 "$log"
    exit 1
}
grep -Fxq "test $unit ... ok" "$log" || exit 1
tail -n 4 "$log"
finish_run
