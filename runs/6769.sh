#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6769
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6769 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs/profile ragon-rs/node-locator ragon-rs/safegit
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
cargo test --manifest-path "$fixture/source/ragon-rs/profile/Cargo.toml" --test profile_run \
    preflight_reads_either_name_of_the_busy_gauges_and_refuses_an_endpoint_without_them -- --exact 2>&1 | tee "$RUN_EVIDENCE/profile_run.log"
expect_cargo_pass "$RUN_EVIDENCE/profile_run.log" preflight_reads_either_name_of_the_busy_gauges_and_refuses_an_endpoint_without_them
cargo test --manifest-path "$fixture/source/ragon-rs/profile/Cargo.toml" --test profile_window \
    a_window_reads_the_vllm_busy_gauges_and_refuses_an_endpoint_without_any -- --exact 2>&1 | tee "$RUN_EVIDENCE/profile_window.log"
expect_cargo_pass "$RUN_EVIDENCE/profile_window.log" a_window_reads_the_vllm_busy_gauges_and_refuses_an_endpoint_without_any
finish_run
