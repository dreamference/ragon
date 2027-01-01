#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11,pytest
# The desktop docs and launcher comment describe the existing Windows node-id access rule.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 2949 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source docs/dev/desktop.md install.ps1 ragon-rs/src/auth/commands.rs \
    ragon-rs/src/node_update.rs tests/test_install_node_ps1.py
cd "$fixture/source"
run_pytest 2 --noconftest tests/test_install_node_ps1.py::test_windows_locality_text_describes_restricted_node_id_access
finish_run
