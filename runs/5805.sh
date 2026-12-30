#!/usr/bin/env bash
# est_minutes=5
# needs=none
# Drive the exporter generation against a disposable collector that refuses its first metrics POST.
set -u -o pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=${RAGON_RUN_HEAD:-unknown}
work=""
finish() {
    [ -z "$work" ] || rm -rf "$work"
    echo "RUN-RESULT issue=5805 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ] && exit 0
    exit 1
}
cd "$(dirname "$0")/.." || finish FAIL
head="$(git rev-parse HEAD 2>/dev/null || echo "$head")"
work="$(mktemp -d)" || finish FAIL
tar --exclude=target -cf - ragon-rs/{log,airgapped,telemetry-export,vectors} | tar -xf - -C "$work" || finish FAIL

test=recovered_collector_receives_pending_cumulative_snapshot
manifest="$work/ragon-rs/telemetry-export/Cargo.toml"
log="$(cargo test --manifest-path "$manifest" --test generation "$test" -- --exact 2>&1)" || {
    printf '%s\n' "$log"
    finish FAIL
}
printf '%s\n' "$log"
[[ "$log" == *"test $test ... ok"* ]] || finish FAIL
finish PASS
