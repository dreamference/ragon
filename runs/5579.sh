#!/usr/bin/env bash
# est_minutes=8 needs=none scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5579}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5579 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
name=admin::native_runner::tests::native_fleet_tags_share_the_admin_state_file
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/fleet-tags.log"
expect_cargo_pass "$RUN_EVIDENCE/fleet-tags.log" "$name"
finish_run
