#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6750
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6750 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs/profile ragon-rs/node-locator ragon-rs/safegit
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
cargo test --manifest-path "$fixture/source/ragon-rs/profile/Cargo.toml" --test profile_run \
    a_cold_request_that_the_server_had_cached_is_discarded_in_every_shape -- --exact 2>&1 | tee "$RUN_EVIDENCE/profile_run.log"
expect_cargo_pass "$RUN_EVIDENCE/profile_run.log" a_cold_request_that_the_server_had_cached_is_discarded_in_every_shape
finish_run
