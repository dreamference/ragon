#!/usr/bin/env bash
# T16, the real run (spec DREAMFERENCE_RAGON_REMOTE_SESSIONS §10, RS4): cloud tasks on two nodes.
# A client sends `ragon cloud exec` to the primary; the primary places the task on the secondary,
# whose job consumer runs it as a node job; the client lists it, reads the diff and applies it.
#
#   t16.sh --primary HOST --secondary HOST --repo URL [--client HOST] [--phase P] [--out DIR] [--dry-run]
#          [--primary-down CMD --primary-up CMD] [--secondary-down CMD --secondary-up CMD]
#          [--env-prefix SH] [--client-env-prefix SH] [--consumer-unit NAME]
#
# Phases, each short enough for one box hold of at most 60 minutes (run them in order):
#   setup    cloud on (and the consumer timer) on both nodes, roles, one environment on the primary
#   run      exec, wait for the end, placement on the secondary, list, status, diff, apply, notice
#   outage   S24: the primary down while a task finishes (its result waits on the secondary);
#            S25: the secondary away while a task runs (the primary pauses its expiry clock and
#            counts the paused time). Each half runs only when both of its commands are given,
#            else it prints SKIP.
#   cleanup  remove the proof environment and switch cloud tasks off on both nodes
#   all      setup, run, outage, cleanup
# HOST is an ssh name; `--client local` (the default) runs the client steps here. The client must
# be signed in to the primary. --dry-run prints every command with its role instead of running it.
# Results go to OUT/results.txt as `T16 PASS|FAIL|SKIP <check> <detail>`; they name roles, never
# hosts. OUT defaults to ./t16-results, so the phases (one per hold) share their state; placement
# is read from the primary's task record (its node_id), not from job units on either machine.
# A side-by-side stand (the node installs untouched): --env-prefix is shell text run before every
# command on a node (HOME, PATH and RAGON_CLOUD_STAND_DIR of the stand; `$HOME` is read on that
# node), --client-env-prefix the same for the client (it also carries CODEX_CLOUD_TASKS_BASE_URL),
# --consumer-unit the stand's consumer timer unit name for the cleanup check.
# Exit 0 only when no check failed.
set -uo pipefail

primary="" secondary="" client="local" repo="" phase="all" out="" dry=0
primary_down="" primary_up="" secondary_down="" secondary_up=""
env_prefix="" client_env_prefix="" consumer_unit="ragon-cloud-consumer.timer"
TASK_WAIT_S=${T16_TASK_WAIT_S:-1800}
POLL_S=15
OUTBOX_WAIT_S=600   # S24: how long the secondary may take to finish and park its report
PAUSE_WAIT_S=600    # S25: how long the primary may take to see the secondary away
GATE_STATE='~/.local/state/dreamference/model-gate/cloud-store'
usage() { sed -n '5,7p' "$0" | sed 's/^# *//' >&2; exit 2; }
while [ $# -gt 0 ]; do
  case "$1" in
    --primary) primary="${2:-}"; shift 2 ;;
    --secondary) secondary="${2:-}"; shift 2 ;;
    --client) client="${2:-}"; shift 2 ;;
    --repo) repo="${2:-}"; shift 2 ;;
    --phase) phase="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    --primary-down) primary_down="${2:-}"; shift 2 ;;
    --primary-up) primary_up="${2:-}"; shift 2 ;;
    --secondary-down) secondary_down="${2:-}"; shift 2 ;;
    --secondary-up) secondary_up="${2:-}"; shift 2 ;;
    --env-prefix) env_prefix="${2:-}"; shift 2 ;;
    --client-env-prefix) client_env_prefix="${2:-}"; shift 2 ;;
    --consumer-unit) consumer_unit="${2:-}"; shift 2 ;;
    --dry-run) dry=1; shift ;;
    *) usage ;;
  esac
done
[ -n "$primary" ] && [ -n "$secondary" ] || usage
[ "$primary" != "$secondary" ] || { echo "the two nodes must differ" >&2; exit 2; }
case "$phase" in setup|run|outage|cleanup|all) ;; *) usage ;; esac
case "$phase" in setup|run|all) [ -n "$repo" ] || { echo "--repo is required for $phase" >&2; exit 2; } ;; esac
out="${out:-./t16-results}"
mkdir -p "$out" && chmod 700 "$out"
results="$out/results.txt"
state="$out/state.env"   # the environment and task ids, carried from one phase (hold) to the next
touch "$state"
# shellcheck disable=SC1090
. "$state"
failed=0

record() {  # a dry run proves nothing: its verdicts are DRY
  local verdict="$1"; [ "$dry" = 1 ] && verdict=DRY
  echo "T16 $verdict $2 ${3:-}" | tee -a "$results"; [ "$verdict" = FAIL ] && failed=1; return 0
}
keep() { grep -v "^$1=" "$state" > "$state.tmp" 2>/dev/null; echo "$1=$2" >> "$state.tmp"; mv "$state.tmp" "$state"; }

# on ROLE CMD: run CMD on the role's machine (ssh, or here for a local client); prints its output.
on() {
  local role="$1" cmd="$2" host
  case "$role" in
    primary) host="$primary"; [ -n "$env_prefix" ] && cmd="$env_prefix; $cmd" ;;
    secondary) host="$secondary"; [ -n "$env_prefix" ] && cmd="$env_prefix; $cmd" ;;
    client) host="$client"; [ -n "$client_env_prefix" ] && cmd="$client_env_prefix; $cmd" ;;
  esac
  if [ "$dry" = 1 ]; then echo "[dry-run] $role: $cmd" >&2; return 0; fi
  if [ "$host" = local ]; then bash -lc "$cmd"; else ssh -o BatchMode=yes "$host" "bash -lc $(printf %q "$cmd")"; fi
}
# json KEY: one top-level key of a JSON document on stdin (empty when absent or unreadable).
json() { python3 -c 'import json,sys
try: d=json.load(sys.stdin)
except ValueError: sys.exit(0)
v=d
for k in sys.argv[1].split("."): v=v.get(k) if isinstance(v,dict) else None
print("" if v is None else v)' "$1"; }

# task_status ID: the client's view of one task (`pending`, `ready`, `applied`, `error`).
task_status() {
  on client "ragon cloud list --json --limit 20" | python3 -c 'import json,sys
try: d=json.load(sys.stdin)
except ValueError: sys.exit(0)
for t in (d.get("tasks") if isinstance(d,dict) else d) or []:
    if t.get("id")==sys.argv[1]: print(str(t.get("status","")).lower())' "$1"
}
wait_task() {  # wait_task ID LIMIT_S: the final status, or `timeout`
  local id="$1" limit="$2" waited=0 s
  [ "$dry" = 1 ] && { echo ready; return; }
  while [ "$waited" -lt "$limit" ]; do
    s=$(task_status "$id")
    case "$s" in ready|applied|error) echo "$s"; return ;; esac
    sleep "$POLL_S"; waited=$((waited + POLL_S))
  done
  echo timeout
}
exec_task() {  # exec_task PROMPT: the new task's id
  local url
  url=$(on client "ragon cloud exec --env $(printf %q "$T16_ENV") $(printf %q "$1")" | tail -n1)
  [ "$dry" = 1 ] && { echo task_dryrun; return; }
  printf '%s\n' "$url" | grep -oE 'task_[A-Za-z0-9]+' | tail -n1
}
# task_field ID KEY: one field of the task's record on the primary (only that field leaves it).
task_field() {
  local code='import json,os,sys
try: t=json.load(open(os.path.expanduser(sys.argv[1])))["tasks"][sys.argv[2]]
except (OSError,ValueError,KeyError,TypeError): sys.exit(0)
v=t.get(sys.argv[3]); print("" if v is None else v)'
  on primary "python3 -c $(printf %q "$code") $GATE_STATE/cloud-state.json $1 $2"
}
node_id() { on "$1" "ragon-admin cloud status --json" | json node_id; }  # node_id ROLE

phase_setup() {
  local role doc
  for role in primary secondary; do
    doc=$(on "$role" "ragon-admin cloud on --json")
    [ "$dry" = 1 ] && { record SKIP "cloud-on-$role" "dry-run"; continue; }
    if [ "$(json enabled <<<"$doc")" = True ]; then record PASS "cloud-on-$role"; else record FAIL "cloud-on-$role" "$(json error <<<"$doc")"; fi
    case "$(json consumer_timer <<<"$doc")" in
      on) record PASS "consumer-timer-$role" ;;
      *) record FAIL "consumer-timer-$role" "$(json consumer_timer <<<"$doc")" ;;
    esac
    doc=$(on "$role" "ragon-admin cloud status --json")
    if [ "$(json role <<<"$doc")" = "$role" ]; then record PASS "role-$role"; else record FAIL "role-$role" "role=$(json role <<<"$doc")"; fi
    [ "$role" = secondary ] && keep T16_SECONDARY_NODE "$(json node_id <<<"$doc")"
  done
  doc=$(on primary "ragon-admin cloud environments add t16-proof $(printf %q "$repo") --json")
  [ "$dry" = 1 ] && { keep T16_ENV env_dryrun; T16_ENV=env_dryrun; record SKIP environment dry-run; return; }
  T16_ENV=$(json id <<<"$doc")
  if [ -n "$T16_ENV" ]; then keep T16_ENV "$T16_ENV"; record PASS environment; else record FAIL environment "$(json error <<<"$doc")"; fi
}

phase_run() {
  [ -n "${T16_ENV:-}" ] || { record FAIL run "no environment: run --phase setup first"; return; }
  local id status diff apply_dir rc placed
  T16_SECONDARY_NODE=${T16_SECONDARY_NODE:-$(node_id secondary)}
  id=$(exec_task "T16 proof: add a file T16_PROOF.md whose only line is: t16 cloud task")
  [ -n "$id" ] || { record FAIL exec "no task id"; return; }
  keep T16_TASK "$id"; record PASS exec "task id returned"
  status=$(wait_task "$id" "$TASK_WAIT_S")
  case "$status" in ready|applied) record PASS finished "$status" ;; *) record FAIL finished "$status" ;; esac
  if [ "$dry" = 0 ]; then
    placed=$(task_field "$id" node_id)
    if [ -n "$placed" ] && [ "$placed" = "${T16_SECONDARY_NODE:-}" ]; then record PASS placed-on-secondary
    else record FAIL placed-on-secondary "the task's node is not the secondary's node id"; fi
  fi
  on client "ragon cloud status $id" > "$out/status.txt"
  [ "$dry" = 1 ] || { [ -s "$out/status.txt" ] && record PASS status || record FAIL status "empty"; }
  diff=$(on client "ragon cloud diff $id")
  [ "$dry" = 1 ] || { grep -q 'T16_PROOF.md' <<<"$diff" && record PASS diff || record FAIL diff "no T16_PROOF.md in the diff"; }
  apply_dir="/tmp/t16-apply-$id"
  on client "rm -rf $apply_dir && git clone -q $(printf %q "$repo") $apply_dir && cd $apply_dir && ragon apply $id && test -f T16_PROOF.md" >/dev/null
  rc=$?
  if [ "$dry" = 0 ]; then
    if [ "$rc" -eq 0 ]; then record PASS apply; else record FAIL apply "the file is not there after ragon apply"; fi
  fi
  on client "rm -rf $apply_dir" >/dev/null
  # The note for a messenger bridge: written on the primary, with no prompt text or diff in it.
  local notices
  notices=$(on primary "cat $GATE_STATE/cloud-notices.json 2>/dev/null")
  if [ "$dry" = 0 ]; then
    grep -q "$id" <<<"$notices" && record PASS notice || record FAIL notice "no entry for the task"
    grep -q 'T16_PROOF\|t16 cloud task' <<<"$notices" && record FAIL notice-private "prompt or diff text in the notice" || record PASS notice-private
  fi
}

phase_outage() {
  [ -n "${T16_ENV:-}" ] || { record FAIL outage "no environment: run --phase setup first"; return; }
  local id status waited waiting paused
  T16_SECONDARY_NODE=${T16_SECONDARY_NODE:-$(node_id secondary)}
  if [ -n "$primary_down" ] && [ -n "$primary_up" ]; then
    id=$(exec_task "T16 outage proof: add a file T16_S24.md whose only line is: results wait on the node")
    wait_running "$id"
    on primary "$primary_down" >/dev/null
    # The secondary finishes and keeps the signed report in its outbox while the primary is down.
    waited=0 waiting=0
    while [ "$dry" = 0 ] && [ "$waited" -lt "$OUTBOX_WAIT_S" ]; do
      waiting=$(on secondary "ragon-admin cloud status --json" | json waiting_reports)
      [ "${waiting:-0}" -ge 1 ] && break
      sleep "$POLL_S"; waited=$((waited + POLL_S))
    done
    [ "$dry" = 1 ] || { [ "${waiting:-0}" -ge 1 ] && record PASS s24-report-waits "waiting_reports=$waiting after ${waited}s" || record FAIL s24-report-waits "no waiting report within ${OUTBOX_WAIT_S}s"; }
    on primary "$primary_up" >/dev/null
    status=$(wait_task "$id" 900)
    case "$status" in ready|applied) record PASS s24-delivered-after-return "$status" ;; *) record FAIL s24-delivered-after-return "$status" ;; esac
  else
    record SKIP s24 "no --primary-down/--primary-up"
  fi
  if [ -n "$secondary_down" ] && [ -n "$secondary_up" ]; then
    id=$(exec_task "T16 away proof: add a file T16_S25.md whose only line is: the clock pauses")
    wait_running "$id"
    on secondary "$secondary_down" >/dev/null
    # The primary marks the task paused (paused_at) once it sees the secondary away.
    waited=0 paused=""
    while [ "$dry" = 0 ] && [ "$waited" -lt "$PAUSE_WAIT_S" ]; do
      paused=$(task_field "$id" paused_at)
      [ -n "$paused" ] && break
      sleep "$POLL_S"; waited=$((waited + POLL_S))
    done
    [ "$dry" = 1 ] || { [ -n "$paused" ] && record PASS s25-paused "paused after ${waited}s away" || record FAIL s25-paused "no pause within ${PAUSE_WAIT_S}s"; }
    sleep_or_dry 120   # stay away a while, so the counted pause is plainly more than noise
    on secondary "$secondary_up" >/dev/null
    status=$(wait_task "$id" 1200)
    case "$status" in ready|applied) record PASS s25-finished-after-return "$status" ;; *) record FAIL s25-finished-after-return "$status" ;; esac
    # The paused time is added to the task's record (paused_s), so its limit moved by the outage.
    paused=$(task_field "$id" paused_s)
    [ "$dry" = 1 ] || { python3 -c 'import sys; sys.exit(0 if float(sys.argv[1] or 0) >= 60 else 1)' "${paused:-0}" \
      && record PASS s25-pause-counted "paused_s=${paused%.*}" || record FAIL s25-pause-counted "paused_s=${paused:-none}"; }
  else
    record SKIP s25 "no --secondary-down/--secondary-up"
  fi
}
wait_running() {  # wait_running ID: until the primary records the task running on the secondary (10 min)
  local waited=0
  [ "$dry" = 1 ] && return
  while [ "$waited" -lt 600 ]; do
    [ "$(task_field "$1" status)" = in_progress ] && [ "$(task_field "$1" node_id)" = "${T16_SECONDARY_NODE:-}" ] && return
    sleep "$POLL_S"; waited=$((waited + POLL_S))
  done
  record FAIL claimed "the task did not start on the secondary within 10 minutes"
}
sleep_or_dry() { [ "$dry" = 1 ] || sleep "$1"; }

phase_cleanup() {
  local role
  if [ -n "${T16_ENV:-}" ]; then
    if on primary "ragon-admin cloud environments remove $(printf %q "$T16_ENV") --json" >/dev/null; then
      record PASS environment-removed
    else
      record FAIL environment-removed "the remove command failed"
    fi
  fi
  for role in primary secondary; do
    on "$role" "ragon-admin cloud off --json" >/dev/null
    [ "$dry" = 1 ] || { on "$role" "systemctl --user is-active $(printf %q "$consumer_unit")" | grep -qx active \
      && record FAIL "consumer-timer-off-$role" || record PASS "consumer-timer-off-$role"; }
  done
}

echo "T16 start phase=$phase dry_run=$dry $(date -u +%FT%TZ)" | tee -a "$results"
case "$phase" in
  setup) phase_setup ;;
  run) phase_run ;;
  outage) phase_outage ;;
  cleanup) phase_cleanup ;;
  all) phase_setup; phase_run; phase_outage; phase_cleanup ;;
esac
echo "T16 end phase=$phase failed=$failed $(date -u +%FT%TZ)" | tee -a "$results"
exit "$failed"
