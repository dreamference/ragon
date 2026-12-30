#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=node,npm,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5645 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/projectfolders.test.ts -t '#5645' --reporter=json --outputFile="$RUN_EVIDENCE/5645.json"
expect_vitest_passes "$RUN_EVIDENCE/5645.json" 1 '#5645'
cd "$fixture/source/ragon-rs/web"
CARGO_PROFILE_TEST_DEBUG=0 cargo test --lib -j "${RUN_CARGO_JOBS:-4}" unicode_project_names_match_desktop_rules \
    > "$RUN_EVIDENCE/5645-web.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/5645-web.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/5645-web.log" project_folders::tests::unicode_project_names_match_desktop_rules
finish_run
