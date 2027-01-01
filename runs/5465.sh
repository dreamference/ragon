#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=5465 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5465-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5465 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-web-rs ragon-rs
names=(
    fetch_reports_an_html_shell_without_readable_body_text
    fetch_names_a_human_check_that_is_only_a_title
    read_does_not_number_a_human_check_that_is_only_a_title
    fetch_reports_the_status_of_an_error_page_without_readable_body_text
    a_router_address_that_answers_with_a_page_that_needs_javascript_is_kept
)
for name in "${names[@]}"; do
    cargo test --manifest-path "$fixture/source/ragon-web-rs/Cargo.toml" --locked \
        -j "${CARGO_BUILD_JOBS:-4}" --test commands "$name" -- --exact \
        > "$RUN_EVIDENCE/$name.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/$name.log"; exit 1; }
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
