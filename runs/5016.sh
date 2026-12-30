#!/usr/bin/env bash
# needs=two-nodes platform=linux est_minutes=50 kit=none tools=python3.11,git,ss,dig,systemd-detect-virt
# The planner fixture driver implements prepare, remove-fixture-dns and restore.
# Prepare arms snapshot rollback for this node, its own relay and dedicated DNS.
# Inputs include authoritative DNS and TCP probe targets for each forward and an unrelated route.
set -euo pipefail
umask 077
blocked() { printf 'BLOCKED %s\n' "$1"; exit 75; }
for name in RUN_REPO RUN_HEAD RAGON_NATIVE_BOOKING HOOKS_FIXTURE_DRIVER HOOKS_FIXTURE_NAME \
    HOOKS_DNS_AUTH HOOKS_RELAY_HOST HOOKS_FORWARD_ONE HOOKS_FORWARD_TWO HOOKS_CONTROL_PORT; do
    [[ -n ${!name:-} ]] || blocked "set $name"
done
[[ ${RUN_PLATFORM:-} == linux ]] || blocked 'book a Linux node and its dedicated relay'
[[ -x $HOOKS_FIXTURE_DRIVER ]] || blocked 'stage the fixture driver'
[[ -n ${RAGON_THROWAWAY_GUEST:-} ]] && systemd-detect-virt --quiet --vm ||
    blocked 'use a disposable virtual machine with rollback'
for tool in git ss dig timeout; do command -v "$tool" >/dev/null || blocked "install $tool"; done
PYTHON=${RUN_PYTHON:-python3}
command -v "$PYTHON" >/dev/null || blocked 'stage candidate Python dependencies'
head=$RUN_HEAD
repo=$(cd "$RUN_REPO" && pwd -P)
result=FAIL
EVIDENCE=
prepared=0
finish() {
    local rc=$?
    trap - EXIT
    if ((prepared)); then
        timeout 300 "$HOOKS_FIXTURE_DRIVER" restore >/dev/null 2>&1 || rc=1
    fi
    if [[ -n $EVIDENCE ]]; then rm -rf -- "$EVIDENCE" || rc=1; fi
    if ((rc)); then result=FAIL; fi
    printf 'RUN-RESULT issue=5016 result=%s platform=linux head=%s needs=two-nodes\n' "$result" "$head"
    [[ $result == PASS ]]
}
[[ $head =~ ^[0-9a-f]{40}$ ]] || blocked 'provide a full candidate commit'
trap finish EXIT
trap 'exit 1' HUP INT TERM
[[ $(git -C "$repo" rev-parse HEAD) == "$head" ]]
[[ -z $(git -C "$repo" status --porcelain --untracked-files=no --ignore-submodules=all) ]]
EVIDENCE=$(mktemp -d)
export PYTHONPATH=$repo PYTHONDONTWRITEBYTECODE=1
cd "$EVIDENCE"
state() {
    "$PYTHON" - "$EVIDENCE" "$HOOKS_FIXTURE_NAME" "$head" "$@" <<'PY'
import json
import sys
from pathlib import Path

from dreamference.remote.remote_settings import RemoteSettings

evidence, name, head, action = sys.argv[1:]
evidence = Path(evidence)
record_path = RemoteSettings.path("remote.json")
switch_path = RemoteSettings.path("hooks.json")

def require(condition, message):
    if not condition:
        raise SystemExit(message)

for path in (record_path, switch_path):
    require(not path.is_symlink() and path.is_file(), f"expected regular {path.name}")
record = json.loads(record_path.read_text())
switch = json.loads(switch_path.read_text())
require(isinstance(record, dict) and isinstance(switch, dict), "expected fixture state objects")

if action in ("port", "stage"):
    journal = record.get("hooks_cleanup")
    require(record.get("hooks_name") == name and isinstance(journal, dict) and journal.get("active") is True,
            "remote.json must have an active cleanup record for the fixture name")
    require(switch.get("enabled") is True and switch.get("name") == name,
            "hooks.json must be enabled for the fixture name")
    port = switch.get("port")
    require(type(port) is int and 1 <= port <= 65535, "invalid fixture listener port")
    if action == "port":
        print(port)
    else:
        (evidence / "remote.before.private.json").write_bytes(record_path.read_bytes())
        (evidence / "hook-port").write_text(f"{port}\n")
        (evidence / "fixture").write_text(f"{head}\n{name}\n")
        RemoteSettings.write({key: value for key, value in record.items()
                              if key not in ("hooks_name", "hooks_cleanup")})
else:
    require((evidence / "fixture").read_text() == f"{head}\n{name}\n", "fixture or head changed")
    require("hooks_name" not in record and "hooks_cleanup" not in record, "remote.json regained a hooks record")
    if action == "pending":
        require("enabled" in switch and switch["enabled"] is None and switch.get("name") == name,
                "retry marker must preserve the fixture name and switch the listener off")
    elif action == "closed":
        require(switch.get("enabled") is False and "name" not in switch, "switch did not settle to closed")
    else:
        raise SystemExit("unknown state check")
PY
}

hooks() {
    local label=$1 expected=$2 command=$3 pattern=$4 rc=0
    timeout 240 "$PYTHON" -c 'import sys; from dreamference.cli import main; main(sys.argv[1:])' \
        remote hooks "$command" >"$EVIDENCE/$label.log" 2>&1 || rc=$?
    printf '%s exit=%s\n' "$label" "$rc"
    test "$rc" = "$expected"
    grep -qF -- "$pattern" "$EVIDENCE/$label.log"
}

listeners() { ss -H -ltn "sport = :$1"; }
listener_closed() {
    local sockets
    sockets=$(listeners "$1")
    test -z "$sockets"
    echo "fixture listener socket absent"
}


# An explicit refusal proves a closed TCP forward. A timeout or routing
# error could mean the relay itself is down and cannot satisfy this check.
forward() {
    "$PYTHON" - "$HOOKS_RELAY_HOST" "$1" "$2" <<'PYTCP'
import socket
import sys

host, port, expected = sys.argv[1:]
try:
    with socket.create_connection((host, int(port)), timeout=5):
        actual = "open"
except ConnectionRefusedError:
    actual = "closed"
except OSError:
    raise SystemExit("fixture relay unreachable")
if actual != expected:
    raise SystemExit(f"expected {expected} fixture route")
PYTCP
}

dns_count() {
    local kind answer
    for kind in A AAAA CAA; do
        answer=$(dig "@$HOOKS_DNS_AUTH" "${HOOKS_FIXTURE_NAME%.}." "$kind" \
            +norecurse +time=4 +tries=1 +noall +comments +answer) || return 1
        grep -Eq 'status: (NOERROR|NXDOMAIN),' <<<"$answer" || return 1
        grep -Eq 'flags:.*[[:space:]]aa([[:space:]]|;)' <<<"$answer" || return 1
        awk -v kind="$kind" '$4 == kind { ++count } END { print count+0 }' <<<"$answer"
    done
}

routing() {
    forward "$HOOKS_FORWARD_ONE" "$1"
    forward "$HOOKS_FORWARD_TWO" "$1"
    forward "$HOOKS_CONTROL_PORT" open
}

distinct_ports() {
    [[ $HOOKS_FORWARD_ONE != "$HOOKS_FORWARD_TWO" &&
        $HOOKS_FORWARD_ONE != "$HOOKS_CONTROL_PORT" &&
        $HOOKS_FORWARD_TWO != "$HOOKS_CONTROL_PORT" ]]
}

distinct_ports
[[ $HOOKS_FIXTURE_NAME =~ ^[A-Za-z0-9.-]+$ && $HOOKS_DNS_AUTH != -* ]]
prepared=1
timeout 300 "$HOOKS_FIXTURE_DRIVER" prepare >/dev/null 2>&1
port=$(state port)
hooks baseline 0 status 'presents the node'
sockets=$(listeners "$port")
[[ -n $sockets ]]
routing open
before=$(dns_count)
[[ $before != $'0\n0\n0' ]]
state stage
hooks disagreement 1 status 'hooks: not confirmed'
for attempt in first-off retry; do
    hooks "$attempt" 1 off 'has no cleanup record'
    grep -qF 'Not closed: the DNS and CAA records' "$EVIDENCE/$attempt.log"
    state pending
    listener_closed "$port"
    routing closed
    [[ $(dns_count) == "$before" ]]
    hooks "$attempt-status" 1 status 'hooks: not confirmed'
done
timeout 300 "$HOOKS_FIXTURE_DRIVER" remove-fixture-dns >/dev/null 2>&1
[[ $(dns_count) == $'0\n0\n0' ]]
hooks confirmed-off 0 off 'The hooks name is closed on this machine, the box and the tunnel.'
state closed
hooks closed-status 0 status 'hooks: off'
listener_closed "$port"
routing closed
hooks repeated-off 0 off 'The hooks name is not on.'
result=PASS
