#!/usr/bin/env bash
# est_minutes=6 needs=none
set -eu

head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
log=
receipt() {
    local rc=$? result=FAIL
    if [ -n "$log" ]; then rm -f "$log" || rc=1; fi
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6269 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
log=$(mktemp)
cd "$repo/ragon-docs-rs"
if cargo test --release --locked -j "${CARGO_BUILD_JOBS:-6}" --test index -- \
    add_and_reindex_do_not_report_an_index_that_never_starts \
    a_run_that_waited_for_the_lock_does_not_index_a_removed_collection --exact >"$log" 2>&1 &&
    grep -q '^test result: ok\. 2 passed; 0 failed; 0 ignored' "$log"; then
    tail -n 6 "$log"
else
    tail -n 30 "$log"
    exit 1
fi
