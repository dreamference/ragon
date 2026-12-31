#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# A turn soon after remote sessions are switched off and on again reaches the phone's push service (a stand-in).
set -u
export PATH="$PATH:$HOME/.cargo/bin"
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
result=FAIL
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
name=a_turn_soon_after_switching_on_again_is_pushed
# The web crate builds by itself only outside the workspace of the Codex export.
if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
    cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --test phone_push "$name" > "$work/log" 2>&1 &&
    grep -q "^test $name ... ok" "$work/log"; then
    result=PASS
elif [[ -e $work/log ]]; then
    tail -n 30 "$work/log"
fi
printf 'RUN-RESULT issue=888 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
