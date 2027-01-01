#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# A linked host reconnects while a host lookup is pending, whether its connection ended during the lookup, just before it, or brought it on.
set -u
export PATH="$PATH:$HOME/.cargo/bin"
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
result=FAIL
tests=(
    a_listener_that_ends_during_a_slow_host_lookup_is_replaced_soon
    a_listener_that_ends_before_a_slow_host_lookup_is_replaced_soon
    a_listener_that_ends_before_a_browser_subscribes_is_replaced_soon
    a_listener_that_ends_between_regular_looks_is_replaced_during_a_slow_one
)
passed() {
    local test
    for test in "${tests[@]}"; do
        grep -Fqx "test $test ... ok" "$1" || return 1
    done
}
if work=$(mktemp -d); then
    trap 'rm -rf -- "$work"' EXIT
    if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
        cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --test phone_push -- "${tests[@]}" --exact > "$work/log" 2>&1 &&
        passed "$work/log"; then
        tail -n 8 "$work/log"
        result=PASS
    elif [[ -f $work/log ]]; then
        tail -n 30 "$work/log"
    fi
fi
printf 'RUN-RESULT issue=7201 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
