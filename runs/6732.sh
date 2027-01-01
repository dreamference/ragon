#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo,python3
# Tracker #6732: an index left in mid-write is reported, or recovered, and not read as empty.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6732 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-rs/airgapped ragon-rs/safegit ragon-code-rs/src/index/quiet_hours.rs
prove() {
    local name=${!#}
    cargo test --locked --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" "$@" \
        -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
}
prove --lib store::tests::a_hot_journal_is_reported_not_read_as_an_empty_index
prove --lib index::tests::an_interrupted_one_document_index_is_recovered_before_it_is_read
prove --test index a_search_names_an_interrupted_collection_and_still_searches_the_others
prove --lib store::tests::a_file_that_is_no_database_is_not_opened
prove --lib index::tests::reading_a_one_document_index_writes_nothing
prove --lib pdf_search::recovery_tests::an_interrupted_entry_is_not_taken_for_one_without_text
prove --test index a_waiter_leaves_an_interrupted_pdf_index_to_the_lock_holder
prove --test index an_interrupted_entry_without_text_or_copy_asks_for_the_pdf_again
prove --test index a_kept_searcher_notes_a_collection_interrupted_since_it_was_opened
prove --test index a_kept_searcher_reopens_a_replaced_database
prove --lib read::tests::a_writer_that_dies_after_the_look_does_not_hide_the_document
prove --lib read::tests::a_failing_query_is_not_a_missing_document
prove --lib locate::tests::a_writer_that_dies_after_the_look_does_not_hide_the_file
prove --lib store::tests::a_database_that_stays_locked_is_reported_as_busy
prove --lib pdf_search::recovery_tests::a_busy_entry_is_not_taken_for_one_removed_from_the_cache
prove --test index a_collection_interrupted_after_the_look_is_named_and_the_others_are_searched
prove --lib index::tests::a_failed_one_document_lookup_is_not_a_missing_document
prove --test index a_remembered_pdf_reports_lookup_errors_without_refetching
prove --test index a_failed_embed_worker_preserves_the_remembered_pdf
prove --test index the_prompt_distinguishes_an_unreadable_index_from_a_pending_index
prove --test index search_embeds_before_locking_a_collection
prove --test index search_releases_a_collection_before_waiting_for_the_next
prove --test index a_document_that_waits_again_is_no_hit_of_the_kept_vectors
finish_run
