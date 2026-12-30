#!/usr/bin/env bash
# est_minutes=8 needs=none tools=cargo
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 6203 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib corrupt_store_file_is_not_overwritten_on_mint
finish_run
