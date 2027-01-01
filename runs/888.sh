#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# A turn soon after remote sessions are switched off and on again reaches the phone's push service (a stand-in),
# also when the gate or the accounts service answers late or slowly, or the connection to the linked computer ended.
set -u
export PATH="$PATH:$HOME/.cargo/bin"
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
result=FAIL
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
names=(
    a_turn_soon_after_switching_on_again_is_pushed
    a_late_no_from_the_gate_after_an_unseen_switch_off_loses_no_turn
    a_late_no_from_the_gate_after_a_seen_switch_off_loses_no_turn
    switching_off_is_seen_while_an_answer_is_awaited
    a_listener_that_ends_is_replaced_soon
    a_host_that_cannot_be_reached_is_not_tried_over_and_over
    the_quick_looks_do_not_check_every_browser_again
    a_slow_sign_in_check_after_switching_on_loses_no_turn
    a_listener_that_ends_during_a_slow_sign_in_check_is_replaced_soon
    the_sign_ins_are_checked_once_at_a_time
    a_signed_out_browser_ends_the_listening
)
all_passed() {
    local name
    for name in "${names[@]}"; do
        grep -q "^test $name ... ok" "$work/log" || { echo "not passed: $name"; return 1; }
    done
}
# The web crate builds by itself only outside the workspace of the Codex export.
if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
    cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --test phone_push -- --exact "${names[@]}" > "$work/log" 2>&1 &&
    all_passed; then
    result=PASS
elif [[ -e $work/log ]]; then
    tail -n 30 "$work/log"
fi
printf 'RUN-RESULT issue=888 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
