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
name=fetch_reports_an_html_shell_without_readable_body_text
cargo test --manifest-path "$fixture/source/ragon-web-rs/Cargo.toml" --locked \
    -j "${CARGO_BUILD_JOBS:-4}" --test commands "$name" -- --exact \
    > "$RUN_EVIDENCE/fetch.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/fetch.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/fetch.log" "$name"
finish_run
