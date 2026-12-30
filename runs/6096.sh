#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific
# covers: On a Mac node `ragon node authorize` refuses a key list it cannot read and leaves its bytes; a missing list still
# works. Windows has the same code; a Linux node authorizes in Python. The key names no primary, so no pin is written.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6096 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin ]] || exit 1
require_kit || exit 1
app=$(mac_app) || exit 1
ragon=$(dirname "$app")/../Resources/ragon
[[ -x $ragon ]] || { echo 'No ragon in Ragon.app' >&2; exit 1; }
export HOME="$fixture/home" CODEX_HOME="$fixture/home/.codex" LC_ALL=C
export XDG_CONFIG_HOME="$HOME/.config" XDG_STATE_HOME="$HOME/.local/state" XDG_DATA_HOME="$HOME/.local/share"
mkdir -p "$HOME/.ssh" "$CODEX_HOME"
keys="$HOME/.ssh/authorized_keys"
public_key='ssh-ed25519 AAAAnew pairing-fixture'

printf '%s\n' "$public_key" | "$ragon" node authorize > "$RUN_EVIDENCE/missing.log" 2>&1 || exit 1
grep -Fq 'ssh-ed25519 AAAAnew ' "$keys" || exit 1

refuses() { # case, words of the error
    local rc=0
    printf '%s\n' "$public_key" | "$ragon" node authorize > "$RUN_EVIDENCE/$1.log" 2>&1 || rc=$?
    chmod 600 "$keys"
    cmp "$fixture/before" "$keys" || { echo "$1: the key list was changed" >&2; exit 1; }
    [[ $rc == 1 ]] || { echo "$1: exit $rc" >&2; exit 1; }
    grep -Fq "$2" "$RUN_EVIDENCE/$1.log" || { echo "$1: another error" >&2; exit 1; }
}

printf 'ssh-ed25519 AAAAold invalid-\377\n' > "$fixture/before"
cp "$fixture/before" "$keys"
refuses invalid-utf8 'valid UTF-8'

printf 'ssh-ed25519 AAAAold existing\n' > "$fixture/before"
cp "$fixture/before" "$keys"
chmod 200 "$keys"
if ( : < "$keys" ) 2>/dev/null; then
    echo 'The permission case needs an account without administrator rights' >&2
    exit 1
fi
refuses permission 'Permission denied'
finish_run
