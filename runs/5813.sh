#!/usr/bin/env bash
# est_minutes=8
# needs=none
# Drive the Linux Alerts action with a disk sample, and the native Alerts action with a volume reading.
set -u -o pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=${RAGON_RUN_HEAD:-unknown}
work=""
finish() {
    [ -z "$work" ] || rm -rf "$work"
    echo "RUN-RESULT issue=5813 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ] && exit 0
    exit 1
}
cd "$(dirname "$0")/.." || finish FAIL
head="$(git rev-parse HEAD 2>/dev/null || echo "$head")"
if [[ "$platform" == linux-* ]]; then
    "${RAGON_RUN_PYTHON:-.venv/bin/python}" -m pytest -q \
        tests/test_admin_local_reads.py::test_disk_alert_keeps_detail_and_cleanup_on_threshold_crossing || finish FAIL
fi
work="$(mktemp -d)" || finish FAIL
tar --exclude=target --exclude=ragon-rs/Cargo.toml -cf - ragon-rs | tar -xf - -C "$work" || finish FAIL
test=admin::native_runner::tests::native_alerts_lists_the_active_disk_cleanup
log="$(cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --lib "$test" -- --exact 2>&1)" || {
    printf '%s\n' "$log"
    finish FAIL
}
printf '%s\n' "$log"
[[ "$log" == *"test $test ... ok"* ]] || finish FAIL
finish PASS
