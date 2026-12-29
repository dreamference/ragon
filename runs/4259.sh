#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# covers: The real remote hooks command in a private home: two state files that disagree are never reported closed, and a retry asks again.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4259 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
printf '%s\n' 'Not shown: a live listener, relay and DNS name (#5016).'
prepare_run_python

# The command runs whole. Only the two programs that would leave this folder are stand-ins: ssh to the relay
# box, which answers when the file box-answers is there, and systemctl, which would restart this user's services.
export HOME="$fixture/home" STAND_IN="$fixture/stand-in" PYTHONPATH="$RUN_REPO" PYTHONDONTWRITEBYTECODE=1
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
state="$HOME/.config/dreamference/remote"
mkdir -p "$state" "$STAND_IN/bin"
chmod 700 "$state"
cat > "$STAND_IN/bin/ssh" <<'SH'
#!/bin/sh
cat > /dev/null
echo asked >> "$STAND_IN/ssh.log"
[ -e "$STAND_IN/box-answers" ] || exit 255
echo ragon-box-ready
SH
printf '#!/bin/sh\nexit 0\n' > "$STAND_IN/bin/systemctl"
chmod +x "$STAND_IN/bin/ssh" "$STAND_IN/bin/systemctl"
export PATH="$STAND_IN/bin:$PATH"
: > "$STAND_IN/ssh.log"
cd "$fixture"

fail() {
    printf 'FAILED: %s\n' "$1" >&2
    exit 1
}

# hooks LABEL EXIT COMMAND: runs `ragon-admin remote hooks COMMAND` and requires that exit code.
hooks() {
    local rc=0
    out="$RUN_EVIDENCE/$1.log"
    timeout 60 python3 -c 'import sys; from dreamference.cli import main; sys.exit(main(sys.argv[1:]))' \
        remote hooks "$3" > "$out" 2>&1 < /dev/null || rc=$?
    printf '%s: hooks %s exit=%s\n' "$1" "$3" "$rc"
    sed 's/^/    /' "$out"
    [[ $rc == "$2" ]] || fail "$1: exit $rc, expected $2"
}

says() { grep -qF -- "$1" "$out" || fail "the answer does not say: $1"; }
never_says() { ! grep -qF -- "$1" "$out" || fail "the answer says: $1"; }
asked() { wc -l < "$STAND_IN/ssh.log"; }
switch() { (umask 077; printf '%s\n' "$1" > "$state/hooks.json"); }
# switch_is ENABLED NAME: what the listener's file says, as JSON values.
switch_is() {
    python3 - "$state/hooks.json" "$1" "$2" <<'PY' || fail "hooks.json is not enabled=$1 name=$2"
import json
import sys

held = json.load(open(sys.argv[1], encoding="utf-8"))
wanted = [json.loads(value) for value in sys.argv[2:]]
sys.exit(["enabled" not in held, held.get("enabled"), held.get("name")] != [False, *wanted])
PY
}

(umask 077; printf '%s\n' '{"dns_name": "remote.example.org", "ssh": "the-box", "node_peer": true}' > "$state/remote.json")

# Control: two files that agree are off.
switch '{"enabled": false}'
hooks agreed 0 status
says 'hooks: off'

# remote.json knows no hooks name, the listener's file says open: no success, and each off asks the box.
switch '{"enabled": true, "name": "hooks.example.org", "port": 3110}'
hooks disagreement 1 status
never_says 'hooks: off'
for attempt in first second; do
    before=$(asked)
    hooks "$attempt-off" 1 off
    says 'Not closed'
    never_says 'is not on'
    [[ $(asked) -gt $before ]] || fail "$attempt off did not ask the box"
    switch_is null '"hooks.example.org"'
    hooks "$attempt-status" 1 status
    never_says 'hooks: off'
done

# Once the box answers, a listener without a name (so without DNS records) is closed and confirmed.
touch "$STAND_IN/box-answers"
switch '{"enabled": true, "port": 3110}'
before=$(asked)
hooks confirmed-off 0 off
[[ $(asked) -gt $before ]] || fail 'the closing off did not ask the box'
switch_is false null
hooks closed-status 0 status
says 'hooks: off'
finish_run
