#!/usr/bin/env bash
# est_minutes=3
# needs=none
# Run the trace-view tests on temporary stores and a fixed clock.
set -u -o pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=${RAGON_RUN_HEAD:-unknown}
work=""
finish() {
    [ -z "$work" ] || rm -rf "$work"
    echo "RUN-RESULT issue=5814 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ] && exit 0
    exit 1
}
cd "$(dirname "$0")/.." || finish FAIL
head="$(git rev-parse HEAD 2>/dev/null || echo "$head")"
work="$(mktemp -d)" || finish FAIL
tar --exclude=target -cf - ragon-rs/log ragon-rs/vectors | tar -xf - -C "$work" || finish FAIL

manifest="$work/ragon-rs/log/Cargo.toml"
for test in overview_filters_trace_rows_by_selected_period detail_keeps_a_root_stored_after_the_span_cap; do
    log="$(cargo test --manifest-path "$manifest" --test telemetry_view "$test" -- --exact 2>&1)" || {
        printf '%s\n' "$log"
        finish FAIL
    }
    printf '%s\n' "$log"
    [[ "$log" == *"test $test ... ok"* ]] || finish FAIL
done
finish PASS
