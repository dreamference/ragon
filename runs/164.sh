#!/usr/bin/env bash
# est_minutes=10
# Tracker #164: the watchdog's own tests, with the one-time restart of the computer and the report to
# systemd. No model, no GPU and no root: nothing on this computer is restarted or repaired. The crate is
# built from a copy, because the launcher's manifest beside it has no workspace to inherit from.
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)}
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
result=FAIL
if cp -R "$root/ragon-rs" "$work/" && rm "$work/ragon-rs/Cargo.toml" &&
    (cd "$work/ragon-rs/watchdog" && cargo test -j 6 --target-dir "$work/target"); then
    result=PASS
fi
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
echo "RUN-RESULT issue=164 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
