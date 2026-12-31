#!/usr/bin/env bash
# Verify a buffered record survives its sender and foreign or unknown UIDs are refused.
# platform=linux,mac needs=none est_minutes=3 scope=shared kit=none tools=cargo
set -u
repo="${RUN_REPO:-$(dirname "$0")/..}"
platform="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}"
head="${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")}"
finish() {
    echo "RUN-RESULT issue=5788 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ]
    exit
}
work="$(mktemp -d)" || finish FAIL
trap 'rm -rf "$work"' EXIT
cp -R "$repo/ragon-rs" "$work/ragon-rs" || finish FAIL
chmod -R u+w "$work/ragon-rs" || finish FAIL
rm "$work/ragon-rs/Cargo.toml" || finish FAIL
cd "$work/ragon-rs/telemetry-store" || finish FAIL
for test in stores_a_record_from_a_sender_that_closed_before_accept kernel_uid_policy_on_all_eleven_endpoints; do
    cargo test --test receiver "$test" -- --exact > "$work/test.log" 2>&1 || { cat "$work/test.log"; finish FAIL; }
    cat "$work/test.log"
    grep -Fq 'test result: ok. 1 passed; 0 failed' "$work/test.log" || finish FAIL
done
finish PASS
