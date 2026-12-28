#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific:linux
# The tests create their own repositories, recorded indexes and sandbox fixtures.
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s)-$(uname -m)}
log=$(mktemp)

receipt() {
    local rc=$? result=FAIL
    rm -f -- "$log"
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=4841 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( rc != 0 )); then exit 1; fi
}
trap receipt EXIT

cd "$repo/ragon-code-rs"
failed=0
check() {
    local target=$1 test=$2
    shift 2
    if cargo test --locked -j 4 "$@" "$test" -- --exact >"$log" 2>&1 &&
        grep -Fxq "test $test ... ok" "$log"; then
        printf 'PASS %s::%s\n' "$target" "$test"
    else
        printf 'FAIL %s::%s\n' "$target" "$test"
        tail -n 25 "$log"
        failed=1
    fi
}

check src/requests.rs requests::tests::acknowledged_exact_survives_drain --lib
check src/index/store.rs index::store::tests::colliding_root_names_keep_both_stores --lib
check tests/router.rs unreadable_changed_file_reports_partial_scan --test router
check tests/router.rs a_file_replaced_by_a_directory_is_counted_as_deleted --test router
check tests/router.rs show_pages_to_the_actual_definition_end --test router
check tests/index.rs indexing_refuses_home_root_and_their_links --test index
check tests/router.rs disabled_index_has_no_prompt_block_or_tool_advertisement --test router
check tests/index.rs rust_sandbox_reads_sibling_crates_without_exposing_the_parent --test index
exit "$failed"
