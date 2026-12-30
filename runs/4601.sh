#!/usr/bin/env bash
# Verify that the Admin board returns the native refusal for a local job.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
export PATH="$PATH:$HOME/.cargo/bin"

repo="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
head="${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}"
platform="${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}"
result=FAIL
work=
finish() {
    if [[ -n "$work" ]]; then rm -rf -- "$work" || true; fi
    echo "RUN-RESULT issue=4601 result=$result platform=$platform head=$head needs=none"
    if [[ "$result" == PASS ]]; then exit 0; fi
    exit 1
}
trap finish EXIT
work=$(mktemp -d)
# The test creates a temporary node home and relays the native runner's response.
cp -R "$repo/ragon-rs" "$work/"
mv "$work/ragon-rs/Cargo.toml" "$work/ragon-rs/Cargo.toml.workspace-off"
cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --lib \
    admin::runtime::tests::the_board_reports_why_a_local_job_cannot_be_cancelled \
    -- --exact | tee "$work/test.log"
if ! grep -q '^test result: ok\. 1 passed;' "$work/test.log"; then exit 1; fi
result=PASS
