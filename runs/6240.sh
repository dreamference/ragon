#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: ragon skill enable says when the skill does not fit the catalogue budget, and saves nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6240 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
copy_source ragon-rs
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in tests::enabling_manual_only_skill_that_cannot_fit_reports_budget_failure; do
    log="$RUN_EVIDENCE/skills-${name##*::}.log"
    (cd "$fixture/source/ragon-rs/skills" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target-skills" cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
