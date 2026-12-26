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
facts() { for c in $V $G; do docker inspect $c --format '{{.Name}} {{.State.Running}} {{.Config.Image}} {{json .Args}}'; done
 echo "bin $(docker exec $V sha256sum /usr/local/bin/ragon-serve | cut -d' ' -f1)"; echo "sparse $(docker logs $V 2>&1 | grep -q 'drafter head: sparse' && echo yes || echo no)"; echo "psi-guard $(systemctl --user is-active ragon-psi-guard)"; }
# off: the installed server was stopped before the hold (file off.before = its container ids and states); such a box is left as found
free() { awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo; }
# restore: with fewer sessions than found the server is started once more, but never after the last try: a healthy server stays up
# settle: the memory of the ended stages comes back over some seconds; the launcher sizes the sessions by what is free when it starts
settle() { a=$(free); for k in $(seq 12); do sleep 5; b=$(free); [ $((b-a)) -lt 100 ] && [ $k -ge 2 ] && break; a=$b; done; say "MemAvailable $b MiB"; }
count() { grep -oE '"--sessions","[0-9]+"' $1 | tr -dc 0-9; }
state() { docker inspect $V $G --format '{{.Name}} {{.Id}} {{.State.Status}} {{.State.StartedAt}}' 2>&1; }
off() { [ -f off.before ] && [ "$(code -m 8 http://127.0.0.1:8000/v1/models)" = 000 ] && state | cmp -s - off.before; }
case $1 in
found) state | grep -q ' running ' && { echo "a server runs"; exit 1; }; state > off.before; cat off.before; exit 0 ;;
facts) facts ;;
check) off && exit 0; up; r=$?; touch .seen; exit $r ;;   # .seen: requests before it were this job's own or already looked at
idle) # anything that makes stopping the server or taking 100 GB wrong; prints the reasons
 r=0; no() { echo "$*"; r=1; }
 c=$(docker ps --format '{{.Names}}' | grep -E 'ragon-swe|ling-swe|gfh[0-9]+'); [ -z "$c" ] || no "task containers: $c"
 u=$(systemctl --user list-units --no-legend --plain --state=running 'ragon-swe-*' 'ling-swe-*' 'gfh8-run-*' 'gfh8-engine-up*' 'gfh9-run-*' 'gfh9-engine-up*' 'gfh7-run-*' 'gfh7-engine-up*' 'gfh1*-run-*' 'gfh1*-engine-up*' | awk '{print $1}'); [ -z "$u" ] || no "night units: $u"
 t=$(($(date +%s)-600)); m=$(stat -c %Y .seen 2>/dev/null || echo 0); [ $((m+1)) -gt $t ] && t=$((m+1))
 n=$(docker logs --since $t $G 2>&1 | grep -c 'model gate: request'); [ "$n" = 0 ] || no "$n requests in the last 10 minutes"
 n=$(ss -Htn state established '( sport = :8000 )' | wc -l); [ "$n" = 0 ] || no "$n open connections on port 8000"
 g=$(nvidia-smi --query-compute-apps=name --format=csv,noheader | grep -v ragon-serve); [ -z "$g" ] || no "other GPU programs: $g"
 b=$(ps -eo comm= | grep -cE '^(rustc|cargo|nvcc|cicc|cc1plus|pytest)$'); [ "$b" = 0 ] || no "$b compiler or test processes"
 x=$(ps -eo args= | grep -cE '^[^ ]*python[^ ]* .*(exec\(eval\(sys\.stdin|-m pytest|/pytest )'); [ "$x" = 0 ] || no "$x test suite processes"
 exit $r ;;
stop) off && exit 0; rm -f off.before; facts > facts.before; [ -s facts.original ] || cp facts.before facts.original; say stop; "$A" server stop >> prod.log 2>&1
 for i in $(seq 30); do [ -z "$(nvidia-smi --query-compute-apps=pid --format=csv,noheader)" ] && [ "$(docker inspect -f '{{.State.Running}}' $V 2>/dev/null)" != true ] && exit 0; sleep 1; done; exit 1 ;;
restore) off && { echo 'no server ran before, left as found'; exit 0; }; again=; settle; for i in 1 2 3 4; do say "start, try $i"; "$A" server start --engine ragon >> prod.log 2>&1; say "rc $?"
  if up; then facts > facts.after; touch .seen; if cmp -s <(norm facts.before) <(norm facts.after); then
   if [ "$(count facts.after)" -lt "$(count facts.original)" ] && [ -z "$again" ] && [ $i -lt 4 ]; then again=1; say "only $(count facts.after) sessions, once more"; "$A" server stop >> prod.log 2>&1; settle; continue; fi
   say restored; echo "sessions $(count facts.after) (found: $(count facts.original)), models and chat 200, same image, program and arguments but the session count"; exit 0; fi; say "healthy, but facts differ"; diff facts.before facts.after >> prod.log; echo "healthy, facts differ"; exit 3; fi; sleep 20; done; exit 1 ;;
esac
