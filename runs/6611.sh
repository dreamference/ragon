#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || export RUN_REPO="$(cd "$(dirname "$0")/.." && pwd)"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6611 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
source "$RUN_REPO/runs/common.bash"
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE="$own_evidence"
fi
cleanup_run() { [[ -z $own_evidence ]] || rm -rf -- "$own_evidence"; }
start_run 6611 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The crate alone: the manifest above it needs the Codex workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" cargo test \
    --manifest-path "$fixture/source/ragon-rs/supervisor/Cargo.toml" --lib a_cut_off_run >"$RUN_EVIDENCE/6611.log" 2>&1 ||
    { tail -n 40 "$RUN_EVIDENCE/6611.log"; exit 1; }
for name in rule_the_one_folder_that_a_cut_off_run_had_set_aside_is_put_back \
    rule_a_cut_off_run_puts_back_the_source_even_after_the_copy_is_removed \
    rule_whatever_else_a_cut_off_run_left_is_for_a_person_who_is_told_where_the_data_is \
    rule_the_clean_up_after_a_cut_off_run_is_finished_by_the_next_one \
    rule_an_update_undone_after_a_cut_off_run_puts_the_folder_back_or_stops_before_the_start \
    rule_the_clean_up_after_a_cut_off_run_never_deletes_what_another_run_sets_aside_meanwhile \
    rule_a_run_that_is_still_at_work_is_not_taken_for_a_cut_off_run \
    rule_no_run_begins_while_an_undone_update_starts_the_node_after_a_cut_off_run; do
    grep -Fxq "test beside_state::tests::$name ... ok" "$RUN_EVIDENCE/6611.log"
done
finish_run
