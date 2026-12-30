#!/usr/bin/env bash
# est_minutes=8 needs=none tools=cargo
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 6219 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib primary_listener_certificate_is_read_from_the_configured_home
finish_run
