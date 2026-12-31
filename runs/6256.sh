#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=platform-specific tools=pytest,python3.11
# covers: An Admin Signal action that sudo refuses says to run the command in a terminal.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6256}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6256 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source contracts dreamference ragon-rs/web scripts tests pyproject.toml
cd "$fixture/source"
prepare_run_python
run_pytest 2 tests/test_admin_signal_error_paths.py::test_a_sudo_refusal_says_to_run_the_command_in_a_terminal
finish_run
