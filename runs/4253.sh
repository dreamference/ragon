#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3.11
# covers: a CAA listing that is not known to be whole, or holds a record that cannot be read, ends the certificate's issue before any DNS change, in Python and Rust.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4253 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
names=(
    a_caa_listing_not_known_to_be_whole_ends_it_before_any_change
    a_listed_caa_record_that_cannot_be_read_ends_it_before_any_change
    obtain_stops_at_a_caa_listing_that_names_more_pages
    obtain_registers_swaps_the_caa_and_runs_lego
)
# The two halves share nothing, so they run side by side.
(cd "$fixture/source/ragon-rs" && exec cargo test --manifest-path remote-node/Cargo.toml --lib -- \
    --exact "${names[@]/#/public_cert::tests::}") > "$RUN_EVIDENCE/cargo.log" 2>&1 &
cargo_pid=$!
cleanup_run() {
    [[ -z $cargo_pid ]] || { kill "$cargo_pid" 2>/dev/null; wait "$cargo_pid"; } || true
}

prepare_run_python || exit 1
cd "$RUN_REPO"
file=tests/test_remote_public_certificate.py
run_pytest 36 \
    "$file::test_a_caa_listing_not_known_to_be_whole_stops_the_issue_before_any_change" \
    "$file::test_a_listed_caa_record_that_cannot_be_read_changes_nothing" \
    "$file::test_records_already_right_are_left_alone" \
    "$file::test_wrong_records_are_deleted_and_the_right_ones_posted" || exit 1

cargo_rc=0
wait "$cargo_pid" || cargo_rc=$?
cargo_pid=
tail -n 20 "$RUN_EVIDENCE/cargo.log"
[[ $cargo_rc == 0 ]] || exit 1
for name in "${names[@]}"; do
    grep -Fxq "test public_cert::tests::$name ... ok" "$RUN_EVIDENCE/cargo.log" || exit 1
done
finish_run
