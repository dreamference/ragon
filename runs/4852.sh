#!/usr/bin/env bash
# est_minutes=15 needs=none platform=spark,linux scope=shared kit=none
set -eu

issue=${1:-4852}
head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
work=
receipt() {
    local rc=$? result=PASS
    if [[ -n "$work" ]]; then rm -rf -- "$work" || rc=1; fi
    if [[ "$rc" -ne 0 ]]; then result=FAIL; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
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

case "$issue" in
    4851) named --test=index copy_becomes_searchable_when_its_original_changes ;;
    4852)
        named --test=index unreadable_documents_drop_stale_text_and_retry
        named --test=index extractor_refresh_keeps_unchanged_passages_searchable
        named --test=index inaccessible_folder_and_root_keep_ids_until_recovery
        named --test=index worker_io_failure_is_retried_without_a_file_change
        named --test=index rebuild_reads_new_passages_after_a_hot_journal
        named --test=index rebuild_skips_an_unreadable_subfolder_but_refuses_an_unreadable_root
        named --lib requests::tests::drain_keeps_concurrent_rebuild
        named --test=index another_session_takes_over_indexing
        named --lib search::tests::filtered_keyword_hit_below_cutoff
        named --test=index whole_sheet_read_requires_exact_name ;;
    4853) named --test=index refused_rebuild_preserves_existing_passages ;;
    4854) named --test=index whole_sheet_read_requires_exact_name ;;
    4855) named --test=index another_session_takes_over_indexing ;;
    4856) named --lib search::tests::filtered_keyword_hit_below_cutoff ;;
    4857)
        named --lib requests::tests::drain_keeps_concurrent_rebuild
        named --lib requests::tests::append_waits_for_the_queue_lock ;;
    4858) named --test=index over_cap_scan_only_removes_deleted_documents ;;
    *) exit 1 ;;
esac
exit "$status"
