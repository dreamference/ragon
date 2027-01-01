#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Follow the cross-site phone document through the authenticated route on its same-site retry.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-5285}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5285-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5285 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=a_cross_site_phone_document_retries_once_under_the_same_sign_in_guard
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    --test phone "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$name.log"
expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
finish_run
