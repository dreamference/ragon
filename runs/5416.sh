#!/usr/bin/env bash
# est_minutes=5 needs=none platform=mac scope=platform-specific kit=none tools=python3
# covers: the Mac half of the installer's SSH consent on a real Remote Login: decline leaves it off, accept turns it
# on, `--undo-remote-login` turns it off, and an account without administrator rights is refused. A hosted Mac is too
# small for a whole node install, so the question is asked by install.sh's own functions; the undo is the command.
# It turns Remote Login on and off and makes an account: only on a Mac that is thrown away (RUN_DISPOSABLE_MAC=1).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [[ ${RUN_DISPOSABLE_MAC:-} != 1 ]]; then
    echo 'TOOLS-MISSING disposable-mac'
    exit 75
fi
start_run 5416 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_mac_session || exit 1
sudo -n true || exit 1
receipt=/usr/local/lib/ragon/remote-login-enabled
plain=ragonplain

cleanup_run() {
    sudo -n /usr/sbin/systemsetup -f -setremotelogin off > /dev/null || true
    if id "$plain" > /dev/null 2>&1; then sudo -n /usr/sbin/sysadminctl -deleteUser "$plain" || return 1; fi
}

state() {
    launchctl print-disabled system | awk '$1 == "\"com.openssh.sshd\"" { print ($3 == "disabled" || $3 == "true") ? "off" : "on" }'
}
expect() { # STATE WHAT
    local now
    now=$(state)
    echo "$2: Remote Login is $now; $(sudo -n /usr/sbin/systemsetup -getremotelogin)"
    [[ $now == "$1" ]] || { echo "expected $1"; exit 1; }
}
terminal() { python3 "$here/5416_terminal.py" "$@"; }

# What install.sh defines before its first action, then the question alone.
end=$(grep -n '^if \[ "\$UNDO_REMOTE_LOGIN" = 1 \]; then$' "$RUN_REPO/install.sh" | cut -d: -f1)
[[ $end =~ ^[0-9]+$ ]] || { echo 'install.sh has changed: no undo step found'; exit 1; }
{
    head -n "$((end - 1))" "$RUN_REPO/install.sh"
    cat <<'SH'
SUDO="sudo -n"
INSTALL_KIND=first
mkdir -p "$LOG_DIR"
mac_folder "$MAC_PREFIX" || { cat "$LOG"; exit 1; }
mac_pairing_enabled || fail "the pairing switch is not read as on"
mac_offer_remote_login
for said in ${STEPS[@]+"${STEPS[@]}"}; do say "$said"; done
SH
} > "$fixture/ask.sh"
[[ ! -e /usr/local/lib/ragon ]] || { echo 'this Mac has a node'; exit 1; }
if [[ -d /usr/local/lib ]]; then # Homebrew's on a hosted Mac; the installer takes root's folders only
    sudo -n chown root:wheel /usr/local /usr/local/lib
    sudo -n chmod go-w /usr/local /usr/local/lib
fi
export HOME="$fixture/home"
mkdir -p "$HOME/.config/dreamference"
printf '[features]\nnode_pairing_v2 = true\n' > "$HOME/.config/dreamference/config.toml"

sudo -n /usr/sbin/systemsetup -f -setremotelogin off
expect off 'at the start'
terminal n bash "$fixture/ask.sh" --role node | tee "$RUN_EVIDENCE/decline.log"
grep -Fq 'Enable Remote Login (SSH)? [y/N]' "$RUN_EVIDENCE/decline.log"
expect off declined
test ! -e "$receipt"
terminal y bash "$fixture/ask.sh" --role node | tee "$RUN_EVIDENCE/accept.log"
grep -Fq 'Remote Login (SSH) enabled.' "$RUN_EVIDENCE/accept.log"
expect on accepted
test -d "$receipt"

# An account of its own without administrator rights: its undo is refused and changes nothing.
cp "$RUN_REPO/install.sh" /private/tmp/ragon-5416-install.sh
chmod 644 /private/tmp/ragon-5416-install.sh
sudo -n /usr/sbin/sysadminctl -addUser "$plain" -password "$(uuidgen)" > "$RUN_EVIDENCE/account.log" 2>&1
if terminal y sudo -n -u "$plain" -H env -u SUDO_USER -u SUDO_UID -u SUDO_GID -u SUDO_COMMAND \
    bash /private/tmp/ragon-5416-install.sh --role node --undo-remote-login > "$RUN_EVIDENCE/plain.log" 2>&1; then
    cat "$RUN_EVIDENCE/plain.log"
    echo 'the undo of an ordinary account was not refused'
    exit 1
fi
cat "$RUN_EVIDENCE/plain.log"
grep -Fq 'Undo needs administrator permission.' "$RUN_EVIDENCE/plain.log"
expect on 'refused for an ordinary account'

terminal n bash "$RUN_REPO/install.sh" --role node --undo-remote-login | tee "$RUN_EVIDENCE/undo-declined.log"
expect on 'undo declined'
terminal y bash "$RUN_REPO/install.sh" --role node --undo-remote-login | tee "$RUN_EVIDENCE/undo.log"
grep -Fq 'Remote Login (SSH) restored to off.' "$RUN_EVIDENCE/undo.log"
expect off undone
test ! -e "$receipt"
rm /private/tmp/ragon-5416-install.sh
finish_run
