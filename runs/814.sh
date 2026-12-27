#!/bin/bash
# Run script for tracker #814 (batch review of the switch remote_sessions). est_minutes=5
# Against a built ragon, with no model, GPU or network beyond this machine: the switch-on tests of the
# exec-server registry and of its air gap, and the text of `ragon relay`'s switched-off hint.
#   RAGON_BIN=<built ragon> bash runs/814.sh      RAGON_TEST_PYTHON names the Python that has pytest
set -u
cd "$(dirname "$0")/.." || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
ragon="${RAGON_BIN:-$HOME/.local/share/dreamference/ragon/bin/ragon}"
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=FAIL
# A missing binary must fail: without it every test below would be skipped.
if [ -x "$ragon" ] &&
    grep -aqF 'under [features] in ~/.ragon/config.toml on the primary' "$ragon" &&
    RAGON_BIN="$ragon" RAGON_TEST_EXEC_REGISTRY_BINARY="$ragon" RAGON_RELEASE_GATE=1 \
        "$python" -m pytest tests/test_exec_server_airgap_binary.py tests/test_model_gate_exec_registry.py -q -rs; then
    result=PASS
fi
echo "RUN-RESULT issue=814 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
