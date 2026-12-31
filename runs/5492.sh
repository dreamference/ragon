#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=python3,cargo,git
# covers: sync::tests::remembered_lan_ip_reaches_the_pinned_hub_and_no_other
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5492 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
test_name=sync::tests::remembered_lan_ip_reaches_the_pinned_hub_and_no_other
log="$RUN_EVIDENCE/test.log"
(cd "$fixture/src/codex-rs" &&
    cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$test_name" -- --exact) > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
finish_run
