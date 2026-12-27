#!/usr/bin/env bash
# #4588: the Signal bridge restores its refusal counts after a restart and expires old group
# administration records, at startup and while it runs. Runs the whole Signal crate.
# Run from a prepared build (the Codex export, or a standalone copy of ragon-rs); SIGNAL_CRATE
# names the crate folder, RUN_HEAD the commit that was built.
# est_minutes=10
# needs=none
set -u
repo=$(cd "$(dirname "$0")/.." && pwd -P)
crate=${SIGNAL_CRATE:-$repo/ragon-rs/signal}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
result=FAIL
if (cd "$crate" && cargo test --release --no-fail-fast); then
    result=PASS
fi
echo "RUN-RESULT issue=4588 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
