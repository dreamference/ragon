#!/bin/bash
# test-mac-hold.sh [PATH_TO_MAC_HOLD]: the two hold kinds, expiry, requests, the legacy lockf and marker,
# against a scratch state dir and a scratch lock file (never ~/.mac-hold or the real lock; the scratch lock must not be named ragon-gpu.lock: a live fill job reads a lockf on such a name as a waiter and yields, 12-08).
set -u
H=${1:-$HOME/bin/mac-hold}
T=$(mktemp -d /tmp/mac-hold-test.XXXXXX)
export MAC_HOLD_DIR=$T/state MAC_HOLD_LEGACY=$T/scratch-hold.lock MAC_HOLD_PROCS='fake-engine-mh' MAC_HOLD_WAITERS='fake-waiter-mh'
touch "$MAC_HOLD_LEGACY"
pass=0; fail=0
ok() { if [ "$1" = "$2" ]; then pass=$((pass+1)); echo "ok   $3"; else fail=$((fail+1)); echo "FAIL $3 (got $1, want $2)"; fi; }
lk() { lockf -k -t 0 "$MAC_HOLD_LEGACY" true 2>/dev/null; echo $?; }

a=$($H hold shared lane-a 10); ok $? 0 "shared hold A"
b=$($H hold shared lane-b 10); ok $? 0 "second shared hold B beside A"
ok "$(lk)" 75 "legacy lockf held while shared holds live (old run2.sh waits)"
$H hold timing lane-c 10 >/dev/null 2>&1; ok $? 75 "timing refused beside shared holds"
$H release lane-a >/dev/null; $H release "$b" >/dev/null
ok "$(lk)" 0 "legacy lockf free after the last shared hold is released"
c=$($H hold timing lane-c 10); ok $? 0 "timing hold C on a free box"
ok "$(lk)" 75 "legacy lockf held by the timing keeper"
$H hold shared lane-d 10 >/dev/null 2>&1; ok $? 75 "shared refused beside timing"
$H hold timing lane-e 10 >/dev/null 2>&1; ok $? 75 "second timing refused"
$H wanted lane-c >/dev/null; ok $? 0 "lane-e's refused timing hold left a request"
rm -f "$MAC_HOLD_DIR"/requests/*.req
$H wanted lane-c >/dev/null; ok $? 1 "nobody waits yet"
$H request shared lane-d 5 >/dev/null
$H wanted lane-c >/dev/null; ok $? 0 "wanted: lane-d's request seen by the holder"
$H status | grep -q "timing lane-c"; ok $? 0 "status names the timing holder"
rm -f "$MAC_HOLD_DIR"/requests/*.req
$H hold timing lane-f 10 >/dev/null 2>&1; ok $? 75 "timing refused beside timing (no wait)"
$H wanted lane-c >/dev/null; ok $? 0 "a refused timing hold leaves a request"
rm -f "$MAC_HOLD_DIR"/requests/*.req
$H hold shared lane-g 10 >/dev/null 2>&1; ok $? 75 "shared refused beside timing (no wait)"
$H wanted lane-c >/dev/null; ok $? 1 "a refused shared hold leaves no request"
$H request shared lane-d 5 >/dev/null
$H release "$c" >/dev/null
ok "$(lk)" 0 "legacy lockf free after timing release"
d=$($H hold shared lane-d 10); ok $? 0 "lane-d gets shared after release; its request cleared"
$H wanted lane-x >/dev/null; ok $? 1 "request cleared on hold"
bash -c 'exec -a fake-waiter-mh sleep 20' & wp=$!; sleep 0.5
$H wanted lane-x >/dev/null; ok $? 0 "a legacy waiter (run2.sh/guard.sh) counts as a request"; kill $wp; wait $wp 2>/dev/null
f=$(ls "$MAC_HOLD_DIR"/holds/*.hold | head -1); sed -i '' "s/^expires=.*/expires=$(( $(date -u +%s) - 1 ))/" "$f"
$H status | grep -q "lane-d"; ok $? 1 "expired hold dropped"
sleep 3; ok "$(lk)" 0 "keeper let go after expiry"
sleep 4 & sp=$!
$H hold timing lane-p 10 --pid $sp >/dev/null; ok $? 0 "timing hold tied to a pid"
wait $sp; sleep 3
$H hold timing lane-q 10 >/dev/null; ok $? 0 "hold dropped when its pid died"; $H release lane-q >/dev/null
out=$($H run timing lane-r 1 -- sh -c 'echo "$RUN2_LOCKED $MAC_HOLD_ID"'); ok $? 0 "run under timing"
case $out in "1 lane-r-"*) ok 1 1 "run exports RUN2_LOCKED=1 and MAC_HOLD_ID";; *) ok "$out" "1 lane-r-..." "run env";; esac
ok "$(lk)" 0 "run released its hold"
bash -c 'exec -a fake-engine-mh sleep 20' & fp=$!; sleep 0.5
$H hold timing lane-s 10 >/dev/null 2>&1; ok $? 75 "timing refused while an engine runs with no hold"; $H release lane-s >/dev/null
$H hold shared lane-s 10 >/dev/null 2>&1; ok $? 75 "shared refused while an engine runs with no hold"
kill $fp; wait $fp 2>/dev/null
echo "other-lane 2026-12-01T05:00:00Z" > "$MAC_HOLD_LEGACY"
$H hold timing lane-t 10 >/dev/null 2>&1; ok $? 75 "fresh label marker of another lane refuses timing"
$H hold shared lane-t 10 >/dev/null; ok $? 0 "marker does not refuse shared"; $H release lane-t >/dev/null
$H hold timing other-lane 10 >/dev/null; ok $? 0 "the marker's own lane may take timing"; $H release other-lane >/dev/null
MAC_HOLD_MARKER_TTL=0 $H hold timing lane-succ 10 >/dev/null; ok $? 0 "a successor ignores a finished lane's marker (MARKER_TTL=0)"; $H release lane-succ >/dev/null
rm -f "$MAC_HOLD_DIR"/requests/*.req
ok "$(head -1 "$MAC_HOLD_LEGACY")" "other-lane 2026-12-01T05:00:00Z" "legacy file content never changed"
export MAC_HOLD_LEGACY=$T/absent.lock
$H hold timing lane-u 10 >/dev/null; ok $? 0 "hold without a legacy file (records only)"
[ -e "$MAC_HOLD_LEGACY" ]; ok $? 1 "legacy file never created"
$H hold shared lane-v 10 >/dev/null 2>&1; ok $? 75 "shared refused beside timing (records only)"
$H release lane-u >/dev/null
# The installed node (program under /usr/local/lib/ragon/) does not refuse a shared hold. Fake `ps`, temporary HOME,
# the default process pattern.
mkdir -p "$T/fakebin" "$T/home"
printf '#!/bin/sh\ncat "$FAKE_PS"\n' > "$T/fakebin/ps"; chmod +x "$T/fakebin/ps"
FAKE_PS=$T/ps.txt
fh() { env -u MAC_HOLD_PROCS -u MAC_HOLD_LEGACY -u MAC_HOLD_DIR HOME="$T/home" PATH="$T/fakebin:$PATH" FAKE_PS="$FAKE_PS" $H "$@"; }
node_procs() {
  echo "  332 /usr/local/lib/ragon/bin/ragon server run --name ragon-node --engine /usr/local/lib/ragon/engine/bin/ragon-serve"
  echo "  340 /usr/local/lib/ragon/engine/bin/ragon-serve --model /tmp/model"
}
node_procs > "$FAKE_PS"
fh hold shared node-a 10 >/dev/null 2>&1; ok $? 0 "first shared hold beside the installed node"
fh hold shared node-b 10 >/dev/null 2>&1; ok $? 0 "second shared hold beside the installed node"
fh status | grep -q "^shared: FREE"; ok $? 0 "status says shared is free beside the installed node"
fh release node-a >/dev/null; fh release node-b >/dev/null
fh hold timing node-t 10 >/dev/null 2>&1; ok $? 75 "timing refused beside the installed node"
rm -f "$T"/home/.mac-hold/requests/*.req
for other in "/opt/other/bin/ragon-serve --model /tmp/m" \
             "/opt/other/bin/ragon-serve --draft /usr/local/lib/ragon/engine/bin/ragon-serve" \
             "/tmp/usr/local/lib/ragon/engine/bin/ragon-serve" \
             "/usr/local/lib/ragon-dev/engine/bin/ragon-serve"; do
  { node_procs; echo "  900 $other"; } > "$FAKE_PS"
  fh hold shared node-c 10 >/dev/null 2>&1; ok $? 75 "shared refused: $other"
  fh hold timing node-d 10 >/dev/null 2>&1; ok $? 75 "timing refused: $other"
  fh release node-c >/dev/null; rm -f "$T"/home/.mac-hold/requests/*.req
done
: > "$FAKE_PS"
fh hold shared node-e 10 >/dev/null 2>&1; ok $? 0 "shared hold on an idle box"
{ node_procs; echo "  900 /opt/other/bin/ragon-serve"; } > "$FAKE_PS"
fh hold shared node-f 10 >/dev/null 2>&1; ok $? 0 "a further shared hold joins a live one, as before"
fh release node-e >/dev/null; fh release node-f >/dev/null
[ -e "$T/home/ragon-gpu.lock" ]; ok $? 1 "no lock file created in the temporary HOME"
echo "passed $pass, failed $fail"
rm -rf "$T"
[ $fail = 0 ]
