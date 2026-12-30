#!/usr/bin/env bash
# est_minutes=8 needs=none scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5610}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5610 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
name=cli::tests::mac_lan_refusal_names_the_installed_service
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/mac-lan.log"
expect_cargo_pass "$RUN_EVIDENCE/mac-lan.log" "$name"
finish_run
