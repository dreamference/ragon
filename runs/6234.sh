#!/usr/bin/env bash
# est_minutes=8 needs=none tools=cargo,python3.11,pytest
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 6234 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q tests/test_admin_audit.py::test_a_cut_character_does_not_hide_the_other_lines
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib audit_reads_the_good_rows_around_a_cut_character
finish_run
