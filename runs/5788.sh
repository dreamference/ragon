#!/usr/bin/env bash
# Verify a buffered record survives its sender and foreign or unknown UIDs are refused.
# platform=linux,macos needs=none est_minutes=3
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
finish() {
    echo "RUN-RESULT issue=5788 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ]
    exit
}
work="$(mktemp -d)" || finish FAIL
trap 'rm -rf "$work"' EXIT
cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
cd "$work/ragon-rs/telemetry-store" || finish FAIL
for test in stores_a_record_from_a_sender_that_closed_before_accept kernel_uid_policy_on_all_eleven_endpoints; do
    cargo test --test receiver "$test" -- --exact > "$work/test.log" 2>&1 || { cat "$work/test.log"; finish FAIL; }
    cat "$work/test.log"
    grep -Fq 'test result: ok. 1 passed; 0 failed' "$work/test.log" || finish FAIL
done
finish PASS
