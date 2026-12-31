#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# The phone opens a session whose history is over 1 MiB: the page's own script, then both routes of the relay.
set -u
export PATH="$PATH:$HOME/.cargo/bin"
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
name=a_long_session_opens_with_what_its_approval_needs
# The web crate builds by itself only outside the workspace of the Codex export.
if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
    node "$work/ragon-rs/web/tests/phone_page.mjs" "$work/ragon-rs/web/static/phone.js" &&
    cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --test phone_push "$name" > "$work/log" 2>&1 &&
    grep -q "^test $name ... ok" "$work/log"; then
    result=PASS
elif [[ -e $work/log ]]; then
    tail -n 30 "$work/log"
fi
printf 'RUN-RESULT issue=6083 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
