#!/usr/bin/env bash
# est_minutes=6
# needs=none
set -euo pipefail
root=${RUN_REPO:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
finish() {
    printf 'RUN-RESULT issue=6649 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" = PASS ]]
}
trap finish EXIT
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"; finish' EXIT
git -C "$root" archive "$head" ragon-rs | tar -x -C "$fixture"
rm "$fixture/ragon-rs/Cargo.toml"
for test in a_limit_interrupt_that_failed_is_sent_again \
            a_queued_turn_tells_its_place_once queued_final_summary_reports_place_and_keeps_budget; do
    cargo test --manifest-path "$fixture/ragon-rs/chat/Cargo.toml" --test hub "$test" -- --exact | tee "$fixture/test.log"
    grep -q '1 passed; 0 failed' "$fixture/test.log"
done
result=PASS
