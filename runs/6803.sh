#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,cargo
# A live event over 1 MiB leaves the phone page connected: the page's own script, then both routes of the relay.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6803}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6803-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6803 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The web crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
node "$fixture/source/ragon-rs/web/tests/phone_page.mjs" \
    "$fixture/source/ragon-rs/web/static/phone.js" > "$RUN_EVIDENCE/phone_page.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/phone_page.log"; exit 1; }
name=a_large_live_event_reaches_the_phone_cut
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    --test phone_push "$name" -- --exact > "$RUN_EVIDENCE/phone_push.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/phone_push.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/phone_push.log" "$name"
finish_run
