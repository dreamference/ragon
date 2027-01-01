#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,cargo
# Only a visible phone page that heard the pushed turn end keeps the push quiet: the page and the worker,
# then the node, which names the turn.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6084}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6084-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6084 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The web crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
node "$fixture/source/ragon-rs/web/tests/phone_page.mjs" \
    "$fixture/source/ragon-rs/web/static/phone.js" > "$RUN_EVIDENCE/phone_page.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/phone_page.log"; exit 1; }
name=an_event_on_a_linked_host_is_pushed_with_its_host_and_its_thread
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    --test phone_push "$name" -- --exact > "$RUN_EVIDENCE/phone_push.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/phone_push.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/phone_push.log" "$name"
finish_run
