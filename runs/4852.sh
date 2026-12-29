#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared
set -eu

head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
work=
receipt() {
    local rc=$? result=PASS
    if [[ -n "$work" ]]; then rm -rf -- "$work" || rc=1; fi
    if [[ "$rc" -ne 0 ]]; then result=FAIL; fi
    printf 'RUN-RESULT issue=4852 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ "$rc" -ne 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
work=$(mktemp -d)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$work/target"}
cd "$repo/ragon-docs-rs"

status=0
cargo fmt --check || exit 1
named() {
    local target=$1 test=$2 log="$work/test.log"
    if cargo test --locked -j 4 "$target" -- "$test" --exact >"$log" 2>&1 &&
        grep -q '^test result: ok\. 1 passed; 0 failed;' "$log"; then
        printf 'PASS %s\n' "$test"
    else
        printf 'FAIL %s\n' "$test"
        tail -n 25 "$log"
        status=1
    fi
}

named --lib requests::tests::drain_keeps_concurrent_rebuild
named --test=index another_session_takes_over_indexing
named --test=index unreadable_documents_drop_stale_text_and_retry
named --lib search::tests::filtered_keyword_hit_below_cutoff
named --test=index whole_sheet_read_requires_exact_name
exit "$status"
