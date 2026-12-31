#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
log=
receipt() {
    rc=$?
    if [[ -n $log ]]; then rm -f -- "$log" || rc=1; fi
    result=FAIL
    if [[ $rc == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=5779 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $rc != 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
log=$(mktemp "${RUN_WORK_DIR:-${TMPDIR:-/tmp}}/ragon-5779.XXXXXXXX")
name=oversized_ods_sheet_is_reported_and_other_sheets_are_indexed
cargo test --locked --manifest-path "$repo/ragon-docs-rs/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test index "$name" -- --exact | tee "$log"
grep -Fxq "test $name ... ok" "$log"
