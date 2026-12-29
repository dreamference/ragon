#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific:linux
# The tests create their own repositories, recorded indexes and sandbox fixtures.
set -euo pipefail

issue=${1:-4841}
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s)-$(uname -m)}
log=$(mktemp)

receipt() {
    local rc=$? result=FAIL
    rm -f -- "$log"
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
    if (( rc != 0 )); then exit 1; fi
}
trap receipt EXIT

cd "$repo/ragon-code-rs"
fail() {
    tail -n 25 "$log"
    exit 1
}
check() {
    local target=$1 test=$2
    shift 2
    cargo test --locked -j 4 "$@" "$test" -- --exact >"$log" 2>&1 || fail
    grep -Fxq "test $test ... ok" "$log" || fail
    printf 'PASS %s::%s\n' "$target" "$test"
}

case "$issue" in
    4841)
        check tests/index.rs rust_sandbox_reads_sibling_crates_without_exposing_the_parent --test index
        check src/index/plan.rs index::plan::tests::linked_worktree_submodule_copy_can_read_its_git_directory --lib
        RAGON_REQUIRE_INDEXERS=1 check tests/index.rs the_sandbox_holds_against_a_hostile_build_script --test index
        ;;
    4842) check tests/router.rs disabled_index_has_no_prompt_block_or_tool_advertisement --test router ;;
    4843) check tests/index.rs indexing_refuses_home_root_and_their_links --test index ;;
    4846) check src/requests.rs requests::tests::acknowledged_exact_survives_drain --lib ;;
    4847) check tests/router.rs show_pages_to_the_actual_definition_end --test router ;;
    4848)
        check tests/router.rs unreadable_changed_file_reports_partial_scan --test router
        check tests/router.rs a_file_replaced_by_a_directory_is_counted_as_deleted --test router
        check src/textscan.rs textscan::tests::missing_candidates_do_not_make_a_scan_partial --lib
        check src/changed.rs changed::tests::a_stamped_child_of_a_replaced_directory_is_deleted --lib
        ;;
    4849) check src/index/store.rs index::store::tests::colliding_root_names_keep_both_stores --lib ;;
    *) exit 1 ;;
esac
