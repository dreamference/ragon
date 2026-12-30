#!/usr/bin/env bash
# est_minutes=6
# needs=none
# Drive the metrics sampler with an idle engine response and expire the Admin card's live readings.
set -u -o pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=${RAGON_RUN_HEAD:-unknown}
work=""
finish() {
    [ -z "$work" ] || rm -rf "$work"
    echo "RUN-RESULT issue=5803 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ] && exit 0
    exit 1
}
cd "$(dirname "$0")/.." || finish FAIL
head="$(git rev-parse HEAD 2>/dev/null || echo "$head")"
"${RAGON_RUN_PYTHON:-.venv/bin/python}" -m pytest -q \
    tests/test_admin_exec.py::test_dashboard_uses_idle_activity_and_expires_live_metrics || finish FAIL

work="$(mktemp -d)" || finish FAIL
tar --exclude=target --exclude=ragon-rs/Cargo.toml -cf - ragon-rs | tar -xf - -C "$work" || finish FAIL
test=metrics::tests::a_sample_uses_running_requests_even_with_configured_session_slots
log="$(cargo test --manifest-path "$work/ragon-rs/node-monitor/Cargo.toml" --lib "$test" -- --exact 2>&1)" || {
    printf '%s\n' "$log"
    finish FAIL
}
printf '%s\n' "$log"
[[ "$log" == *"test $test ... ok"* ]] || finish FAIL
finish PASS
