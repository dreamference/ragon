#!/usr/bin/env bash
# The node's side of the nightly launcher build on a project Mac (docs/dev/ci-runners.md): copies
# mac_nightly_launcher.sh to the Mac, runs it over ssh, and reports. Started by the user timer
# ragon-mac-nightly-launcher.timer (04:00 and 06:30 UTC).
#
#   MAC_NIGHTLY_HOST   the Mac's ssh name (default puffin-studio-2)
#   MAC_NIGHTLY_STATE  state here (default ~/.local/state/dreamference/mac-nightly-launcher)
#
# After a PASS or FAIL the later slot has nothing to do (a result under 12 hours old ends the run);
# a SKIP is retried by the second slot and reported only there. The monitor's check
# (checks/mac-nightly-launcher.sh in the node's config) goes red when `last-pass` is older than
# 36 hours.
#   Inbox lines: "mac-nightly-launcher: PASS <commit> (<n> tests, <min> min)" or
#                "mac-nightly-launcher: FAIL <commit> <first failing test or error>; log <host>:<path>, tail <path>".
set -uo pipefail
HOST="${MAC_NIGHTLY_HOST:-puffin-studio-2}"
STATE="${MAC_NIGHTLY_STATE:-$HOME/.local/state/dreamference/mac-nightly-launcher}"
HERE="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$STATE"
exec 9>"$STATE/lock"
flock -n 9 || { echo "a drive run is going"; exit 0; }

now=$(date -u +%s)
if [ -f "$STATE/last-result" ] && [ $(( now - $(stat -c %Y "$STATE/last-result") )) -lt 43200 ]; then
    echo "a result under 12 hours old exists: $(cat "$STATE/last-result")"
    exit 0
fi
final=0; [ "$(date -u +%H)" -ge 6 ] && final=1
inbox() { command -v coord-inbox >/dev/null && coord-inbox add "mac-nightly-launcher: $1" || true; }

if ! ssh -o ConnectTimeout=20 -o BatchMode=yes "$HOST" 'mkdir -p ~/work/mac-nightly' 2>/dev/null \
   || ! scp -q -o BatchMode=yes "$HERE/mac_nightly_launcher.sh" "$HOST:work/mac-nightly/run.sh"; then
    [ $final = 1 ] && inbox "SKIP the Mac was not reachable over ssh"
    exit 0
fi
out="$STATE/run-$(date -u +%Y%m%dT%H%M).out"
timeout 12600 ssh -o BatchMode=yes -o ServerAliveInterval=60 "$HOST" 'bash ~/work/mac-nightly/run.sh' >"$out" 2>&1
line="$(grep -a '^MAC-NIGHTLY-RESULT ' "$out" | tail -1)"
[ -z "$line" ] && line="MAC-NIGHTLY-RESULT status=skip commit=- seconds=0 log=none detail=no result line (ssh dropped or timed out)"
status="${line#*status=}"; status="${status%% *}"
commit="${line#*commit=}"; commit="${commit%% *}"
secs="${line#*seconds=}"; secs="${secs%% *}"
log="${line#*log=}"; log="${log%% detail=*}"
detail="${line#*detail=}"
case "$secs" in (*[!0-9]*|"") secs=0 ;; esac
min=$(( secs / 60 ))
case "$status" in
    pass)
        echo "$line" > "$STATE/last-result"
        date -u +%s > "$STATE/last-pass"; echo "$commit" >> "$STATE/last-pass"
        inbox "PASS $commit ($detail, $min min)" ;;
    fail)
        echo "$line" > "$STATE/last-result"
        # Keep the log's tail here: the Mac's log is on the Mac.
        [ "$log" != none ] && ssh -o BatchMode=yes "$HOST" "tail -n 200 '$log'" > "$STATE/fail-$commit.tail" 2>/dev/null
        inbox "FAIL $commit $detail; log $HOST:$log, tail $STATE/fail-$commit.tail" ;;
    *)
        echo "$line" > "$STATE/last-skip"
        [ $final = 1 ] && inbox "SKIP $detail (no PASS since $(cat "$STATE/last-pass" 2>/dev/null | head -1 | xargs -I{} date -u -d @{} +%FT%TZ 2>/dev/null))" ;;
esac
echo "$line"
