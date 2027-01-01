#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared tools=cargo,python3.11
set -euo pipefail
cd "${RUN_REPO:?}"
source runs/common.bash
start_run 5256 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
for name in node_help_lists_request_only_when_enabled node_usage_lists_request_only_where_it_is_a_command; do
    cargo test --profile ci-test -p ragon-launcher --test node_cli -j "${CARGO_BUILD_JOBS:-4}" \
        -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
