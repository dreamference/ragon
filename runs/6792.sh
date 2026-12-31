#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=codex-export
# #6792: the one-trace test of the Signal bridge waits for the third turn to end before it reads the records.
# RUN_CODEX_RS is the patched Codex workspace (codex-rs) that holds the crate; without it, the workspace two
# folders above the signal crate is used.
set -u

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
log=
receipt() {
    rc=$?
    if [ -n "$log" ]; then rm -f "$log"; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6792 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

workspace=${RUN_CODEX_RS:-$repo/codex/codex-rs}
[ -f "$workspace/Cargo.toml" ] || { echo "No Codex workspace at $workspace"; exit 1; }
log=$(mktemp)
cd "$workspace" || exit 1
cargo test --release -p ragon-signal --lib an_accepted_message_is_one_trace > "$log" 2>&1
rc=$?
grep -E '^test |^test result|panicked|left:|right:|^error' "$log" | head -n 20
[ "$rc" -eq 0 ] && grep -q '^test result: ok\. 1 passed' "$log"
