#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,python3.11,setsid,env,grep
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5174}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5174 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy'; then
    prepare_run_python
fi
run_pytest 1 tests/test_node_pairing.py::test_the_push_terminal_can_be_interrupted_when_the_tests_ignore_sigint
finish_run
