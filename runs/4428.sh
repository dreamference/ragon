#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Verify that a question about changing the model reaches Ask with the Models page's field.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-4428}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-4428-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 4428 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for test in changing_the_model_includes_the_model_name_field_in_the_ask_reference \
    a_question_that_names_a_page_gets_that_page_s_controls_however_full_the_page_data_is; do
    name=admin::ask::tests::$test
    log=$RUN_EVIDENCE/$test.log
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
        --lib "$name" -- --exact > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
done
finish_run
