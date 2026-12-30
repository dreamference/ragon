#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=cargo
# covers: a search with a time limit asks only engines that can apply it; when none can, the service answers 422 with
# the reason and ragon-search prints that reason, not the words for an outage.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5986 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-web-rs ragon-rs
# The search service is a workspace of its own; the launcher crate above it only resolves inside the codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target"
cd "$fixture/source/ragon-rs/search-service"
service=core::service::tests::a_time_limited_search_skips_engines_without_the_filter
cargo test --locked --lib "$service" -- --exact 2>&1 | tee "$RUN_EVIDENCE/service.log"
expect_cargo_pass "$RUN_EVIDENCE/service.log" "$service"
cd "$fixture/source/ragon-web-rs"
command=a_time_range_no_engine_can_apply_is_said_and_is_not_an_outage
cargo test --locked --test commands "$command" -- --exact 2>&1 | tee "$RUN_EVIDENCE/command.log"
expect_cargo_pass "$RUN_EVIDENCE/command.log" "$command"
finish_run
