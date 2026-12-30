#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5665 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-web-rs ragon-rs
manifest="$fixture/source/ragon-web-rs/Cargo.toml"
cargo test --manifest-path "$manifest" -j 4 --lib remote_search_recovery_names_both_platforms
cargo test --manifest-path "$manifest" -j 4 --test commands search_names_the_command_that_starts_an_unreachable_searxng
finish_run
