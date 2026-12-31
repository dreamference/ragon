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
finish_run
