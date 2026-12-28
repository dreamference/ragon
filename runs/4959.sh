#!/usr/bin/env bash
# est_minutes=15 needs=model platform=linux,spark scope=platform-specific:linux
# Code index and document index: the named tests of each item of #4959. Needs cargo, bwrap and a systemd user
# manager. The two tests that read pictures and PDFs need RAGON_DOCS_LIB_DIR (PDFium, ONNX Runtime) and
# RAGON_DOCS_OCR_DIR (the OCR models); without them they are reported as a failure, not skipped.
set -eu

head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
work=
receipt() {
    rc=$?
    if [ -n "$work" ]; then rm -rf "$work" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4959 result=%s platform=%s head=%s needs=model\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
work=$(mktemp -d)
target=${CARGO_TARGET_DIR:-$work/target}
rc=0

# Each name must be run and pass: a filter that finds nothing, or a test that says it skipped, fails.
named() { # crate, cargo target arguments, test name
    local crate=$1 what=$2 name=$3 log="$work/one.log"
    # shellcheck disable=SC2086
    if (cd "$repo/$crate" && CARGO_TARGET_DIR="$target/$crate" cargo test --release $what -- "$name" --nocapture) \
        > "$log" 2>&1 && grep -Eq '^test result: ok\. [1-9][0-9]* passed' "$log" && ! grep -q '^skipped:' "$log"
    then
        echo "PASS $crate $name"
    else
        echo "FAIL $crate $name"
        tail -n 30 "$log"
        rc=1
    fi
}

code=ragon-code-rs
named $code "--lib" a_settings_file_cannot_turn_on_a_search_by_meaning_that_does_not_exist  # 3888
named $code "--test router" a_held_repository_is_reported_and_never_queued                 # 4362
named $code "--test submodules" a_choice_in_a_held_repository_promises_no_re_index         # 4362
named $code "--test index" indexers_reached_through_a_symlinked_directory_still_run        # 4049
named $code "--lib" a_link_to_a_home_that_is_itself_a_link_is_not_resolved                   # 4049
named $code "--test index" dotnet_can_lock_under_the_account_home_when_home_is_elsewhere   # 3966
named $code "--test fixture_git" fixture_git_ignores_the_callers_repository_and_configuration # 4096
named $code "--test fixture_git" a_windows_path_is_handed_to_git_and_toml_as_a_person_spells_it # 3928
named ragon-docs-rs "--lib" only_the_pieces_of_one_arabic_line_are_joined                  # 3841
named ragon-docs-rs "--lib" the_pieces_of_an_arabic_line_are_one_line_read_from_the_right  # 3841
named ragon-docs-rs "--lib" numbers_and_latin_words_stay_where_an_arabic_line_has_them     # 3841
named ragon-docs-rs "--test index" a_lock_on_another_file_system_is_not_held               # 1090
named ragon-docs-rs "--test index" an_arabic_line_detected_in_pieces_is_read_from_the_right # 3841, real models
named ragon-docs-rs "--test index" pdf_search_waits_for_the_embedding_no_longer_than_docs_pdf_wait_s # 3871
[ "$rc" -eq 0 ]
