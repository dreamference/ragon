#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,windows scope=platform-specific kit=none tools=pwsh
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-6216}
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) os=windows ;; *) os=linux ;; esac
export RUN_PLATFORM=${RUN_PLATFORM:-$os}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6216 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
command -v pwsh >/dev/null  # without it the tests skip
run_pytest 2 tests/test_install_ps1.py::test_install_echoes_sandbox_share_warnings_when_setup_exits_zero \
    tests/test_install_ps1.py::test_the_sandbox_warning_survives_the_code_page_of_the_administrator_step
finish_run
