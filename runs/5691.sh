#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared tools=python3.11,node,npm,strace,tmux
# Recorded engine and remote reconnect checks with a built launcher.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5691 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
test -x "$RAGON_E2E_RAGON"
export RAGON_E2E_RAGON RAGON_E2E_REQUIRE=1
RAGON_E2E_RAGON=$(realpath "$RAGON_E2E_RAGON")
select_run_python
mkdir -p "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
"$RUN_PYTHON" -m venv "$fixture/venv"
export PATH="$fixture/venv/bin:$PATH"
export RUNNER_TEMP="$fixture"
export PYTEST_ADDOPTS=-rA

cd "$fixture/source"
python -m pip install -e ".[dev]" pytest 2>&1 | tee "$RUN_EVIDENCE/install.log"
python -m pytest tests/test_e2e_remote_session.py tests/test_remote_reconnect_line.py -q \
    2>&1 | tee "$RUN_EVIDENCE/remote-session.log"
bash tests/claude_sessions/install.sh "$RUNNER_TEMP/claude" \
    2>&1 | tee "$RUN_EVIDENCE/recorded-engine-install.log"
RAGON_CLAUDE_SESSIONS="$RUNNER_TEMP/claude" python -m pytest tests/test_gate_claude_sessions.py -k ragon_claude -q \
    2>&1 | tee "$RUN_EVIDENCE/recorded-engine.log"
finish_run
