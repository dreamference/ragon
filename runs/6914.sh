#!/usr/bin/env bash
# est_minutes=6
# needs=none
set -euo pipefail
root=${RUN_REPO:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
finish() {
    printf 'RUN-RESULT issue=6914 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" = PASS ]]
}
trap finish EXIT
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"; finish' EXIT
git -C "$root" archive "$head" ragon-rs | tar -x -C "$fixture"
rm "$fixture/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/ragon-rs/web/Cargo.toml" --test public_signin_ws \
    a_scheduled_turn_goes_on_when_a_session_that_followed_it_ends \
    -- --exact | tee "$fixture/test.log"
grep -q '1 passed; 0 failed' "$fixture/test.log"
result=PASS
