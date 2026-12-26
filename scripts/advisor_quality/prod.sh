#!/bin/bash
# prod.sh found|facts|check|idle|stop|restore: the installed model server of this box (engine and gate containers), by ragon-admin.
# spark_box.py calls it while it holds the box's GPU lock.
id -nG | grep -qw docker || exec sg docker -c "bash $0 $*"
cd "$(dirname "$0")"; A=$HOME/.local/bin/ragon-admin; [ -x "$A" ] || A=$HOME/.local/share/dreamference/venv/bin/ragon-admin
V=dreamference-vllm-8000 G=dreamference-gate-8000
say() { echo "$(date -u +%FT%TZ) $*" >> prod.log; }
code() { curl -s -o /dev/null -w '%{http_code}' -m 60 "$@"; }
norm() { grep -v ^psi "$1" | sed -E 's/"--(sessions|batch)","[0-9]+"/"--\1","N"/g'; }   # the launcher sizes the sessions by the free memory
up() { [ "$(code http://127.0.0.1:8000/v1/models)" = 200 ] && [ "$(code -H 'Content-Type: application/json' -d '{"model":"RadixArk/Qwen3.8-27B-NVFP4","messages":[{"role":"user","content":"Say hi"}],"max_tokens":4}' http://127.0.0.1:8000/v1/chat/completions)" = 200 ]; }
facts() {
 for c in "$V" "$G"; do
  details=$(docker inspect "$c" --format '{{.Name}} {{.State.Running}} {{.Config.Image}} {{json .Args}}') || return 1
  [ -n "$details" ] || return 1
  printf '%s\n' "$details"
 done
 binary=$(docker exec "$V" sha256sum /usr/local/bin/ragon-serve) || return 1
 [ -n "$binary" ] || return 1
 sparse=$(set -o pipefail; docker logs "$V" 2>&1 | awk '/drafter head: sparse/ {seen=1} END {print seen ? "yes" : "no"}') || return 1
 guard=$(systemctl --user is-active ragon-psi-guard) || case "$?/$guard" in 3/*|4/inactive) ;; *) return 1 ;; esac
 [ -n "$guard" ] || return 1
 printf 'bin %s\nsparse %s\npsi-guard %s\n' "${binary%% *}" "$sparse" "$guard"
}
# off: the installed server was stopped before the hold (file off.before = its container ids and states); such a box is left as found
free() { awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo; }
# restore: with fewer sessions than found the server is started once more, but never after the last try: a healthy server stays up
# settle: the memory of the ended stages comes back over some seconds; the launcher sizes the sessions by what is free when it starts
settle() { a=$(free); for k in $(seq 12); do sleep 5; b=$(free); [ $((b-a)) -lt 100 ] && [ $k -ge 2 ] && break; a=$b; done; say "MemAvailable $b MiB"; }
count() { grep -oE '"--sessions","[0-9]+"' $1 | tr -dc 0-9; }
state() { docker inspect $V $G --format '{{.Name}} {{.Id}} {{.State.Status}} {{.State.StartedAt}}' 2>&1; }
off() {
 [ -s off.before ] || return 1
 snapshot=$(state) || return 1
 [ "$snapshot" = "$(cat off.before)" ] || return 1
 status=$(code -m 8 http://127.0.0.1:8000/v1/models) || [ "$?" = 7 ] || return 1
 [ "$status" = 000 ]
}
case $1 in
found) snapshot=$(state) || exit 1
 [ -n "$snapshot" ] && [ "$(printf '%s\n' "$snapshot" | awk 'NF != 4 || $3 != "exited" {bad=1} END {print (!bad && NR==2)}')" = 1 ] || { echo "expected two stopped containers"; exit 1; }
 printf '%s\n' "$snapshot" > off.before.tmp && mv off.before.tmp off.before ;;
facts) facts ;;
check) off && exit 0; up || exit 1; touch .seen ;;   # .seen: requests before it were this job's own or already looked at
idle) # anything that makes stopping the server or taking 100 GB wrong; prints the reasons
 r=0; no() { echo "$*"; r=1; }
 containers=$(docker ps --format '{{.Names}}') || exit 1
 c=$(grep -E 'ragon-swe|ling-swe|gfh[0-9]+' <<< "$containers"); [ -z "$c" ] || no "task containers: $c"
 u=$(systemctl --user list-units --no-legend --plain --state=running 'ragon-swe-*' 'ling-swe-*' 'gfh8-run-*' 'gfh8-engine-up*' 'gfh9-run-*' 'gfh9-engine-up*' 'gfh7-run-*' 'gfh7-engine-up*' 'gfh1*-run-*' 'gfh1*-engine-up*') || exit 1
 [ -z "$u" ] || no "night units: $u"
 t=$(($(date +%s)-600)); m=$(stat -c %Y .seen 2>/dev/null || echo 0); [ $((m+1)) -gt $t ] && t=$((m+1))
 logs=$(docker logs --since "$t" "$G" 2>&1) || exit 1
 n=$(grep -c 'model gate: request' <<< "$logs"); [ "$n" = 0 ] || no "$n requests in the last 10 minutes"
 sockets=$(ss -Htn state established '( sport = :8000 )') || exit 1
 [ -z "$sockets" ] || no "open connections on port 8000"
 programs=$(nvidia-smi --query-compute-apps=name --format=csv,noheader) || exit 1
 g=$(grep -v ragon-serve <<< "$programs"); [ -z "$g" ] || no "other GPU programs: $g"
 names=$(ps -eo comm=) || exit 1
 b=$(grep -cE '^(rustc|cargo|nvcc|cicc|cc1plus|pytest)$' <<< "$names"); [ "$b" = 0 ] || no "$b compiler or test processes"
 args=$(ps -eo args=) || exit 1
 x=$(grep -cE '^[^ ]*python[^ ]* .*(exec\(eval\(sys\.stdin|-m pytest|/pytest )' <<< "$args"); [ "$x" = 0 ] || no "$x test suite processes"
 exit $r ;;
stop)
 bash "$0" idle || exit 1
 if [ -f off.before ]; then
  off || exit 1
 else
  up || exit 1
  facts > facts.before.tmp && mv facts.before.tmp facts.before || exit 1
 fi
 # The recovery owner takes the same lock before ending the workload group.
 exec 9>>.stop.lock && flock -x 9 || exit 1
 printf '{}\n' > hold.tmp && mv hold.tmp hold.json || exit 1
 [ ! -f off.before ] || exit 0
 say stop; "$A" server stop >> prod.log 2>&1 9>&-
 # A dead client can leave a daemon request pending or miss the second container.
 # Wait for its exit; after 30 seconds finish the same stop if it was never delivered.
 for c in "$V" "$G"; do
  while [ "$(docker inspect -f '{{.State.Running}}' "$c")" != false ]; do
   say "waiting for $c to stop; keeping the hold"
   timeout 30 docker wait "$c" >> prod.log 2>&1 || docker stop "$c" >> prod.log 2>&1
   sleep 1
  done
 done
 exec 9>&-
 for i in $(seq 30); do
  gpu=$(nvidia-smi --query-compute-apps=pid --format=csv,noheader) || exit 1
  [ -z "$gpu" ] && exit 0
  sleep 1
 done; exit 1 ;;
restore) if [ -e off.before ]; then off && echo 'no server ran before, left as found' || exit 1; exit 0; fi
 if up; then
  facts > facts.after && cmp -s <(norm facts.before) <(norm facts.after) || exit 1
  echo 'service already healthy'; exit 0
 fi
 again=; settle; for i in 1 2 3 4; do say "start, try $i"; "$A" server start --engine ragon >> prod.log 2>&1; say "rc $?"
  if up; then facts > facts.after || exit 1; touch .seen; if cmp -s <(norm facts.before) <(norm facts.after); then
   if [ "$(count facts.after)" -lt "$(count facts.before)" ] && [ -z "$again" ] && [ $i -lt 4 ]; then again=1; say "only $(count facts.after) sessions, once more"; "$A" server stop >> prod.log 2>&1; settle; continue; fi
   say restored; echo "sessions $(count facts.after) (found: $(count facts.before)), models and chat 200, same image, program and arguments but the session count"; exit 0; fi; say "healthy, but facts differ"; diff facts.before facts.after >> prod.log; echo "healthy, facts differ"; exit 3; fi; sleep 20; done; exit 1 ;;
esac
