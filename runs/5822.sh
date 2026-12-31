#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5822 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/skills ragon-rs/safegit ragon-rs/node-locator
cd "$fixture/source/ragon-rs/skills"
name=catalog::tests::customize_disabled_skill_frees_catalogue_budget
cargo test --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/skills.log"
expect_cargo_pass "$RUN_EVIDENCE/skills.log" "$name"
finish_run
