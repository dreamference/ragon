#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7055 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-docs-rs ragon-code-rs/src/index/quiet_hours.rs ragon-rs/airgapped ragon-rs/safegit
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
for name in \
    a_collection_removed_during_a_run_is_not_indexed_again \
    a_collection_added_again_during_a_run_never_shows_the_removed_text \
    a_removal_left_by_a_killed_run_is_finished_by_the_next_run_or_removal \
    failed_removal_save_preserves_the_index_through_a_sweep \
    cli_search_requests_an_index_for_a_readded_collection \
    a_collection_that_cannot_be_indexed_does_not_end_the_run \
    a_docs_toml_broken_during_a_run_fails_the_later_collections_one_by_one; do
    cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" --locked --test index \
        -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/7055-$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/7055-$name.log" "$name"
done
finish_run
