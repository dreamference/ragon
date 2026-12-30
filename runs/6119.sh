#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo
# A failed mDNS registration is tried again at the next look; the registration is a stand-in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6119 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
for name in node_advertise_macos::register_tests::failed_mdns_start_is_retried_on_next_recheck \
    node_advertise_macos::register_tests::a_network_nothing_is_announced_on_is_not_tried_again; do
    cargo test --release -p ragon-launcher --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
