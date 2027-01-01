#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# A linked host reconnects and sends a push while the previous host lookup is still pending.
set -u
export PATH="$PATH:$HOME/.cargo/bin"
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
result=FAIL
test=a_listener_that_ends_during_a_slow_host_lookup_is_replaced_soon
if work=$(mktemp -d); then
    trap 'rm -rf -- "$work"' EXIT
    if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
        cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --test phone_push -- "$test" --exact > "$work/log" 2>&1 &&
        grep -Fqx "test $test ... ok" "$work/log"; then
        tail -n 5 "$work/log"
        result=PASS
    elif [[ -f $work/log ]]; then
        tail -n 30 "$work/log"
    fi
fi
printf 'RUN-RESULT issue=7201 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
