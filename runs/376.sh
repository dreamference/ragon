#!/bin/bash
# est_minutes=20 needs=none platform=mac scope=platform-specific kit=none
# Run script for tracker #376, Mac half. Unattended and changes no system setting.
# On a real Mac: the switch is read (runs/4875.sh); the undo with nothing to undo says so; an undo
# with a receipt (in a temporary folder) is refused over SSH; the real Remote Login state is compared
# before and after. Where a Python with pytest is there (RAGON_TEST_PYTHON names it), the installer's
# Mac tests also run against a disposable Mac with stand-ins for sudo, launchctl and systemsetup.
# It does not prove a real decline, accept or undo: those need a person at the Mac with
# administrator rights.
set -u
cd "${RUN_REPO:-$(dirname "$0")/..}" || exit 1
# The tests write over the files they copy, and the checkout of a run is read only.
work="$(mktemp -d)" || exit 1
trap 'rm -rf "$work"' EXIT
tar --exclude=node_modules --exclude=target --exclude=.git -cf - . | tar -xf - -C "$work" && chmod -R u+rwX "$work" || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
result=PASS
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="${RUN_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}"
cd "$work" || exit 1
ran=""
if [ "$platform" = mac ]; then
    bash runs/4875.sh || result=FAIL
    login() { launchctl print-disabled system | grep -F '"com.openssh.sshd"'; }
    before="$(login)"
    prefix="$(mktemp -d)" || exit 1
    undo() { RAGON_MAC_PREFIX="$prefix" bash install.sh --role node --undo-remote-login < /dev/null 2>&1; }
    said="$(undo)" || result=FAIL
    case "$said" in *"no Remote Login (SSH) change to undo"*) ;; *) echo "$said"; result=FAIL ;; esac
    mkdir "$prefix/remote-login-enabled"
    if said="$(export SSH_CONNECTION="run script"; undo)"; then result=FAIL; fi
    case "$said" in *"Undo Remote Login locally on the Mac"*) ;; *) echo "$said"; result=FAIL ;; esac
    [ -d "$prefix/remote-login-enabled" ] || result=FAIL
    [ "$(login)" = "$before" ] || result=FAIL
    rm -rf "$prefix"
    ran="mac"
fi
if "$python" -c 'import pytest, tomllib' 2> /dev/null; then
    "$python" -m pytest tests/test_install_mac_node.py -q || result=FAIL
    ran="$ran tests"
else
    echo "The installer tests were not run: $python has no pytest or no tomllib."
fi
[ -n "$ran" ] || result=FAIL
echo "Ran:$ran"
echo "RUN-RESULT issue=376 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
