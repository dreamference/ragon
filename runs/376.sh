#!/bin/bash
# Run script for tracker #376, Mac half. est_minutes=10
# Unattended and changes no system setting: the installer's Remote Login tests run against a
# disposable Mac (stand-ins for sudo, launchctl and systemsetup), and on a real Mac the undo with
# nothing to undo is run, with the real Remote Login state compared before and after.
# It does not prove a real decline, accept or undo: those need a person at the Mac with
# administrator rights.
#   bash runs/376.sh            RAGON_TEST_PYTHON names the Python that has pytest
set -u
cd "$(dirname "$0")/.." || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
result=PASS
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
"$python" -m pytest tests/test_install_mac_node.py -q -k 'remote_login or undo' || result=FAIL
if [ "$platform" = darwin ]; then
    platform=mac
    login() { launchctl print-disabled system | grep -F '"com.openssh.sshd"'; }
    before="$(login)"
    empty="$(mktemp -d)" || exit 1
    said="$(RAGON_MAC_PREFIX="$empty" bash install.sh --role node --undo-remote-login 2>&1)" || result=FAIL
    case "$said" in *"no Remote Login (SSH) change to undo"*) ;; *) echo "$said"; result=FAIL ;; esac
    [ "$(login)" = "$before" ] || result=FAIL
    rmdir "$empty"
fi
echo "RUN-RESULT issue=376 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
