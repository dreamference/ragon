#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5830 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/apps ragon-rs/airgapped ragon-rs/node-locator dreamference tests setup.py pyproject.toml
cd "$fixture/source"
name=http::tests::oversized_get_reports_reply_size
cargo test --manifest-path ragon-rs/apps/Cargo.toml --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/apps.log"
expect_cargo_pass "$RUN_EVIDENCE/apps.log" "$name"
"$RUN_PYTHON" -m pytest -q tests/test_google_workspace_reader.py::test_calendar_lists_are_compact_but_single_event_keeps_description
finish_run
