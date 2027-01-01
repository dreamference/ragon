#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=git,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5065}"
export RUN_PLATFORM="${RUN_PLATFORM:-mac}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5065 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# Linux refuses the second bind by itself, so a pass there would prove nothing.
[[ $(uname -s) == Darwin ]]
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json
prepare_run_python 'tzlocal>=5.0'
cd "$fixture/source"
run_pytest 1 'tests/test_service_port_conflicts.py::test_late_gate_bind_failure_leaves_existing_shared_units_enabled[late-bind]'
finish_run
