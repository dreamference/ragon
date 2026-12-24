#!/bin/bash
# test-mac-hold-keeper.sh [PATH_TO_MAC_HOLD]: a yielded and re-taken hold must not lock out its own job
# (12-07: the S8 q4 night was refused by its own keeper 36 times). Scratch state dir and lock file only.
set -u
H=${1:-$HOME/bin/mac-hold}
T=$(mktemp -d /tmp/mac-hold-keeper-test.XXXXXX)
export MAC_HOLD_DIR=$T/state MAC_HOLD_LEGACY=$T/scratch-hold.lock MAC_HOLD_PROCS='fake-engine-mh' MAC_HOLD_WAITERS='fake-waiter-mh'
touch "$MAC_HOLD_LEGACY"
pass=0; fail=0
ok() { if [ "$1" = "$2" ]; then pass=$((pass+1)); echo "ok   $3"; else fail=$((fail+1)); echo "FAIL $3 (got $1, want $2)"; fi; }
lk() { lockf -k -t 0 "$MAC_HOLD_LEGACY" true 2>/dev/null; echo $?; }
kpids() { ps -axo pid=,command= | grep -F "mac-hold _keep" | grep -v grep | awk -v l="$1" 'index($0, "keep timing " l "-") {print $1}'; }

# 1. Yield without a clean release (the night killed the keeper by pid and the hold file stayed), then re-take.
id=$($H hold timing lane-y 10 --fill); ok $? 0 "first take"
kp=$(cat "$MAC_HOLD_DIR/holds/$id.keeper"); kill "$kp"; sleep 1   # yield that left the hold file behind
$H hold timing lane-y 10 --fill >/dev/null 2>&1; ok $? 0 "re-take by the same label after an unclean yield"
n=$(ls "$MAC_HOLD_DIR"/holds/*.hold | wc -l | tr -d ' '); ok "$n" 1 "one hold file for the label after the re-take"
$H release lane-y >/dev/null

# 2. A keeper whose hold file is gone and that does not exit by itself (stopped), then re-take.
id=$($H hold timing lane-z 10); kp=$(cat "$MAC_HOLD_DIR/holds/$id.keeper")
kill -STOP $(kpids lane-z) 2>/dev/null; rm -f "$MAC_HOLD_DIR/holds/$id.hold"
ok "$(lk)" 75 "stuck orphan keeper holds the lock"
$H hold timing lane-z 10 >/dev/null 2>&1; ok $? 0 "re-take replaces the orphan keeper"
ok "$(kpids lane-z | wc -l | tr -d ' ')" 2 "exactly one keeper (lockf and its child) left"
$H release lane-z >/dev/null

# 3. Release ends the keeper and returns only when it is gone.
id=$($H hold timing lane-r 10); $H release lane-r >/dev/null
ok "$(lk)" 0 "lock free the moment release returns"
ok "$(kpids lane-r | wc -l | tr -d ' ')" 0 "no keeper process left after release"
id=$($H hold shared lane-s 10); $H release lane-s >/dev/null
ok "$(lk)" 0 "shared keeper gone with the last shared hold"

# 4. Owner process gone: the keeper releases by itself.
sleep 600 & op=$!
id=$($H hold timing lane-o 10 --pid $op); ok "$(lk)" 75 "held while the owner lives"
kill $op; wait $op 2>/dev/null; sleep 5
ok "$(lk)" 0 "owner gone: lock released by the keeper itself"
ok "$(kpids lane-o | wc -l | tr -d ' ')" 0 "owner gone: keeper exited"

# 5. status names the keeper pid and the owner.
sleep 600 & op=$!
id=$($H hold timing lane-t 10 --pid $op); kp=$(cat "$MAC_HOLD_DIR/holds/$id.keeper")
out=$($H status); echo "$out" | grep -q "keeper pid $kp (alive), owner pid $op (alive)"; ok $? 0 "status line: keeper pid and owner"
$H release lane-t >/dev/null; kill $op; wait $op 2>/dev/null

# 6. A keeper of ANOTHER state dir (a live night's) is never touched by this dir's sweep or release.
T2=$(mktemp -d /tmp/mac-hold-keeper-test2.XXXXXX); touch "$T2/other.lock"
other=$(MAC_HOLD_DIR=$T2/state MAC_HOLD_LEGACY=$T2/other.lock $H hold timing lane-x 10)
$H hold timing lane-w 10 >/dev/null; $H release lane-w >/dev/null; $H status >/dev/null
ok "$(kpids lane-x | wc -l | tr -d ' ')" 2 "another state dir's keeper survives sweep and release"
MAC_HOLD_DIR=$T2/state MAC_HOLD_LEGACY=$T2/other.lock $H release lane-x >/dev/null; rm -rf "$T2"

# 7. The shared keeper started by the first hold serves the second one after the first is released.
id=$($H hold shared lane-1 10); id2=$($H hold shared lane-2 10); $H release "$id" >/dev/null
ok "$(lk)" 75 "first shared hold released: lock still held for the second"
$H release "$id2" >/dev/null; ok "$(lk)" 0 "last shared hold released: lock free"

# 8. A hold until its owner ends has no expiry.
sleep 600 & op=$!
id=$($H hold shared lane-u owner --pid $op); ok "$(sed -n 's/^expires=//p' "$MAC_HOLD_DIR/holds/$id.hold")" owner "no expiry stored"
$H status | grep "lane-u" | grep -q "end of its owner"; ok $? 0 "status says what ends it"; ok "$(lk)" 75 "held while the owner lives"
kill $op; wait $op 2>/dev/null; sleep 5
ok "$(lk)" 0 "owner gone: lock released"
$H hold shared lane-u owner >/dev/null 2>&1; ok $? 2 "refused without --pid"

echo "passed $pass, failed $fail"
rm -rf "$T"
[ $fail = 0 ]
