#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5828 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/skills ragon-rs/safegit
cd "$fixture/source/ragon-rs/skills"
name=tests::path_override_links_both_same_source_skills
cargo test --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/skills.log"
expect_cargo_pass "$RUN_EVIDENCE/skills.log" "$name"
finish_run
