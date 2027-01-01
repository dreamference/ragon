#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=cargo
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
cargo_args=(--locked --manifest-path "$repo/ragon-docs-rs/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" --test index)
original=oversized_ods_sheet_is_reported_and_other_sheets_are_indexed
cargo test "${cargo_args[@]}" "$original" -- --exact | tee "$log"
grep -Fxq "test $original ... ok" "$log"

cargo test "${cargo_args[@]}" spreadsheet_budget_ | tee "$log"
for case in \
    ods_counts_retained_sheets_together \
    ods_ignores_nested_table_counters \
    ods_isolates_bad_repeat \
    sparse_rows_keep_later_sheets_and_locations \
    sparse_row_ranges_use_the_units_they_overlap \
    xml_stops_reading_after_the_retained_prefix \
    xls_counts_retained_sheets_together \
    xls_reports_oversized_sheet_and_preserves_summary \
    xlsb_stops_reading_after_the_retained_prefix \
    xls_short_last_sector_is_indexed \
    xls_sheet_without_eof_is_indexed \
    xls_sheet_pointer_into_the_metadata_is_read \
    xls_wrong_sector_count_is_indexed \
    xls_isolates_a_sheet_it_cannot_measure \
    workbooks_are_read_again
do
    grep -Fxq "test spreadsheet_budget_$case ... ok" "$log"
done
