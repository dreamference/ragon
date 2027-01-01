#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=rustc
# Checks the policy domain mapping used by the macOS browser launch guard.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6982 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
rustc --edition 2024 --test "$RUN_REPO/ragon-rs/browser/src/managed_mac_domain.rs" -o "$fixture/domain-tests"
test=tests::edge_channels_share_one_policy_domain
"$fixture/domain-tests" --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/domain.log"
expect_cargo_pass "$RUN_EVIDENCE/domain.log" "$test"
finish_run
