#!/usr/bin/env bash
# The router's box proof on two nodes (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, T17; S25).
#
#   run.sh --primary SSH --secondary SSH --thread ID [--phase t17|gate|app-server|reboot]
#          [--primary-address A] [--secondary-address A] [--port N] [--user NAME]
#          [--accounts-host SSH|local] [--allow-reboot] [--codex PATH] [--wait S] [--dry-run]
#
# The nodes' own install is never touched: the branch's gate modules are staged into
# ~/work/router-proof on both nodes, where a proof gate runs on its own port with its own state,
# test certificates and placement.json (primary P with the secondary S as its peer).
# --thread is a thread of the proof's user that S already holds: no new one is placed on a node.
# Each proof gate carries sessions to its node's shared app-server and has a dead model upstream
# (it never serves model traffic). router_proof.py then attaches at P like a client and proves T17
# and, per phase, the pause of S's thread and the delivery of held input:
#   t17         both threads, one merged list (no outage)
#   gate        S's proof gate is stopped, then started again
#   app-server  S's shared app-server is stopped, then started again (a restart with a gap)
#   reboot      S is rebooted (needs --allow-reboot); the script starts S's proof gate when S
#               is back and checks that S's units and port 8000 come back as they were
# Each phase is one run that fits one 60-minute hold. The bearer comes from RAGON_PROOF_TOKEN, else
# a key named router-proof is minted for --user on the accounts primary and revoked at exit.
# --codex PATH also runs an unmodified Codex TUI (tmux) on the latest thread, the one on S (a
# remote `codex resume <id>` looks the id up among local sessions, so it resumes with --last), and
# checks that it shows the pause line. At exit both proof gates are stopped and ~/work/router-proof is removed; the proof's
# threads stay on the nodes. Output names the nodes only as P and S. --dry-run prints every
# command (hosts shown as P, S, A) and runs nothing.
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
# Every model_gate_*.py the gate can import, also those a switch loads later (tests/test_router_proof.py).
GATE_FILES="service adapters guard tls listener door auth compat placement managed control_access relay relay_link router control pause cloud exec_registry exec_entry exec_harness nodes report metrics trace openai pdf claude claude_access claude_betas claude_images claude_keys claude_route claude_stream claude_thinking claude_tools claude_web api_error api_services key_usage key_meter raw_usage unframed turns heard metered_answer"
GATE_SUPPORT_FILES="config/port_claim.py config/port_taken_error.py config/telemetry_producer.py node/cluster_tls.py node/group_endpoint/load.py"
WORK="work/router-proof"
SOCKET='/run/user/$(id -u)/ragon/app-server.sock'

die() { echo "PROOF FAIL setup: $*" | mask; exit 2; }

mask() { # names and addresses of the nodes never reach the output
  local h out=""
  for h in "${RP_PRIMARY:-}:P" "${RP_PADDR:-}:P" "${RP_SECONDARY:-}:S" "${RP_SADDR:-}:S" "${RP_ACCOUNTS:-}:A"; do
    [ -n "${h%:*}" ] && [ "${h%:*}" != local ] && out="$out s|${h%:*}|${h##*:}|g;"
  done
  sed -e "${out:-s|^||}" -e 's|/home/[^/ ]*|~|g'
}

# -- the hooks the driver calls (run.sh _hook NAME), with the parent's settings in RP_* ----------
host_of() { case "$1" in P) echo "$RP_PRIMARY" ;; S) echo "$RP_SECONDARY" ;; A) echo "$RP_ACCOUNTS" ;; esac; }

on() { # on ROLE COMMAND... : runs a command on a node (or prints it with --dry-run)
  local role="$1"; shift
  if [ "${RP_DRY:-0}" = 1 ]; then echo "[dry-run] $role: $*" | mask; return 0; fi
  if [ "$role" = A ] && [ "$RP_ACCOUNTS" = local ]; then bash -c "$*"; return $?; fi  # $?: in the exit trap a bare return gives the trap's status
  ssh -o BatchMode=yes -o ConnectTimeout=15 "$(host_of "$role")" "$@"
}

gate_up() { # gate_up ROLE: starts the role's proof gate unless its port listens, then waits for it
  on "$1" "cd $WORK && if ! ss -ltn | grep -q ':$RP_PORT '; then RAGON_APP_SERVER_SOCKET=$SOCKET \
setsid nohup python3 -I -S gate/model_gate_service.py --listen 0.0.0.0:$RP_PORT --upstream 127.0.0.1:9 \
--state state --tls tls >> gate.log 2>&1 < /dev/null & echo \$! > gate.pid; fi; \
for i in \$(seq 30); do ss -ltn | grep -q ':$RP_PORT ' && exit 0; sleep 1; done; exit 1"
}

gate_down() { # gate_down ROLE: kills the proof gate by its pid, only if that pid is the gate
  on "$1" "cd $WORK 2>/dev/null && p=\$(cat gate.pid 2>/dev/null) && \
grep -qa model_gate_service /proc/\$p/cmdline 2>/dev/null && kill \$p; \
for i in \$(seq 15); do ss -ltn | grep -q ':$RP_PORT ' || exit 0; sleep 1; done; exit 1"
}

app_server() { # stop: returns at once; start: waits (bounded) for the socket
  if [ "$1" = stop ]; then on S "systemctl --user stop ragon-app-server.service"; return; fi
  on S "systemctl --user start ragon-app-server.service && \
for i in \$(seq 60); do [ -S $SOCKET ] && exit 0; sleep 2; done; exit 1"
}

boot_id() { on S "cat /proc/sys/kernel/random/boot_id"; }

snapshot() { on S "systemctl --user is-active ragon-app-server.service ragon-accounts.service \
| paste -sd, -; ss -ltn | grep -c ':8000 '; docker ps -q 2>/dev/null | wc -l"; }

back_after_reboot() { # waits (bounded) for S to come back with a new boot id, its socket, its gate
  [ "${RP_DRY:-0}" = 1 ] && { on S "(wait for a new boot id, the socket, start the proof gate)"; return 0; }
  local i now
  for i in $(seq 90); do
    now=$(boot_id 2>/dev/null) && [ -n "$now" ] && [ "$now" != "$(cat "$RP_LOCAL/boot")" ] && break
    sleep 10
  done
  [ "$now" != "$(cat "$RP_LOCAL/boot")" ] || return 1
  on S "for i in \$(seq 120); do [ -S $SOCKET ] && exit 0; sleep 5; done; exit 1" && gate_up S
}

tui_ready() {
  [ "${RP_DRY:-0}" = 1 ] && { echo "[dry-run] local: tmux codex resume --last (the S thread) --remote wss://127.0.0.1 tunnel to P:$RP_PORT/"; return 0; }
  # Codex reaches P through an ssh tunnel on loopback: the proof certificate carries the loopback
  # address, and a Codex build without the system's resolver cannot look up an mDNS name.
  local lport=$((RP_PORT + 1))
  ssh -o BatchMode=yes -o ExitOnForwardFailure=yes -N -L "127.0.0.1:$lport:$RP_PADDR:$RP_PORT" \
    "$RP_PRIMARY" < /dev/null > /dev/null 2>&1 &
  echo $! > "$RP_LOCAL/tunnel.pid"
  for _ in $(seq 20); do ss -ltn | grep -q "127.0.0.1:$lport " && break; sleep 1; done
  # a Codex home of its own: the provider has the node's name (resume finds the thread by it) and
  # needs no sign-in; the turns run on the node, never here
  mkdir -p "$RP_LOCAL/codex-home" && printf '%s\n' 'model_provider = "ragon"' '[model_providers.ragon]' \
    'name = "ragon"' 'base_url = "http://127.0.0.1:9/v1"' 'requires_openai_auth = false' \
    > "$RP_LOCAL/codex-home/config.toml"
  tmux new-session -d -s router-proof-tui -x 200 -y 50 \
    "CODEX_HOME=$RP_LOCAL/codex-home RAGON_PROOF_TOKEN=\$(cat $RP_LOCAL/token) CODEX_CA_CERTIFICATE=$RP_LOCAL/ca-p.pem \
SSL_CERT_FILE=$RP_LOCAL/ca-p.pem $RP_CODEX resume --all --include-non-interactive --last --remote wss://127.0.0.1:$lport/ \
--remote-auth-token-env RAGON_PROOF_TOKEN 2> $RP_LOCAL/tui.err" && sleep 10 && tmux has-session -t router-proof-tui \
    || { tail -n 2 "$RP_LOCAL/tui.err" 2>/dev/null | mask; return 1; }
}

tui_paused() {
  local i
  [ "${RP_DRY:-0}" = 1 ] && { echo "[dry-run] local: tmux capture-pane, look for the pause line"; return 0; }
  for i in $(seq 60); do
    tmux capture-pane -p -t router-proof-tui 2>/dev/null | grep -q "is unreachable since" && return 0
    sleep 1
  done
  tmux capture-pane -p -t router-proof-tui 2>/dev/null | grep -v '^ *$' | tail -n 8 | mask
  return 1
}

if [ "${1:-}" = _hook ]; then
  case "${2:-}" in
    break-gate) gate_down S ;;
    mend-gate) gate_up S ;;
    break-app-server) app_server stop ;;
    mend-app-server) app_server start ;;
    break-reboot) boot_id > "$RP_LOCAL/boot" && { on S "sudo -n systemctl reboot"; true; } ;;
    mend-reboot) back_after_reboot ;;
    tui-ready) tui_ready ;;
    tui-paused) tui_paused ;;
    *) exit 2 ;;
  esac
  exit
fi

# -- the run --------------------------------------------------------------------------------------
phase=t17; thread=""; allow_reboot=0; codex=""; wait_s=900; user=""
RP_PRIMARY=""; RP_SECONDARY=""; RP_PADDR=""; RP_SADDR=""; RP_PORT=18461; RP_ACCOUNTS=local; RP_DRY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --primary) RP_PRIMARY="$2"; shift 2 ;;
    --secondary) RP_SECONDARY="$2"; shift 2 ;;
    --primary-address) RP_PADDR="$2"; shift 2 ;;
    --secondary-address) RP_SADDR="$2"; shift 2 ;;
    --port) RP_PORT="$2"; shift 2 ;;
    --user) user="$2"; shift 2 ;;
    --accounts-host) RP_ACCOUNTS="$2"; shift 2 ;;
    --thread) thread="$2"; shift 2 ;;
    --phase) phase="$2"; shift 2 ;;
    --allow-reboot) allow_reboot=1; shift ;;
    --codex) codex="$2"; shift 2 ;;
    --wait) wait_s="$2"; shift 2 ;;
    --dry-run) RP_DRY=1; shift ;;
    *) die "unknown argument (see the head of run.sh)" ;;
  esac
done
[ -n "$RP_PRIMARY" ] && [ -n "$RP_SECONDARY" ] && [ -n "$thread" ] || die "--primary, --secondary and --thread are needed"
case "$phase" in t17|gate|app-server|reboot) ;; *) die "unknown phase" ;; esac
[ "$phase" != reboot ] || [ "$allow_reboot" = 1 ] || die "the reboot phase needs --allow-reboot"
[ -n "$RP_PADDR" ] || RP_PADDR="$RP_PRIMARY"
[ -n "$RP_SADDR" ] || RP_SADDR="$RP_SECONDARY"
[ -z "$codex" ] || [ "$RP_DRY" = 1 ] || command -v tmux >/dev/null || die "--codex needs tmux here"
RP_LOCAL=$(mktemp -d); chmod 700 "$RP_LOCAL"
RP_CODEX="$codex"
export RP_PRIMARY RP_SECONDARY RP_PADDR RP_SADDR RP_PORT RP_ACCOUNTS RP_DRY RP_LOCAL RP_CODEX

key_minted=0
staged=0  # set once this run starts to write ~/$WORK: before that, the folder and gate there are not ours
cleanup() {
  [ -n "$codex" ] && [ "$RP_DRY" = 0 ] && tmux kill-session -t router-proof-tui 2>/dev/null
  [ -s "$RP_LOCAL/tunnel.pid" ] && kill "$(cat "$RP_LOCAL/tunnel.pid")" 2>/dev/null
  if [ "$RP_DRY" = 1 ]; then echo "[dry-run] P, S: stop the proof gate (by its pid), remove ~/$WORK"
  elif [ "$staged" = 1 ]; then for role in P S; do gate_down "$role" >/dev/null 2>&1; on "$role" "rm -rf $WORK" >/dev/null 2>&1; done; fi
  if [ "$key_minted" = 1 ]; then
    local out
    if out=$(on A "PATH=\$HOME/.local/bin:\$PATH ragon-admin node user key '$user' --revoke router-proof" 2>&1); then
      echo "PROOF INFO the proof's key is revoked"
    else
      echo "PROOF FAIL cleanup: revoke the key router-proof of the user by hand ($(echo "$out" | tail -n 1))" | mask
    fi
  fi
  rm -rf "$RP_LOCAL"
}
trap cleanup EXIT

# Preflight: python3, the app-server socket, a free port, sudo for a reboot.
for role in P S; do
  on "$role" "python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' && [ -S $SOCKET ] \
&& ! ss -ltn | grep -q ':$RP_PORT '" || die "$role: needs python3 >= 3.11, its app-server socket and port $RP_PORT free"
done
[ "$phase" != reboot ] || on S "sudo -n true" || die "S: the reboot needs sudo without a password"

# Stage the branch's gate modules and fresh test certificates on both nodes.
archive_args=(-C "$repo/dreamference/vllm_server")
read -r -a gate_modules <<< "$GATE_FILES"
read -r -a gate_support <<< "$GATE_SUPPORT_FILES"
for module in "${gate_modules[@]}"; do
  archive_args+=("model_gate_$module.py")
done
for source in "${gate_support[@]}"; do
  archive_args+=(-C "$repo/dreamference/${source%/*}" "${source##*/}")
done
staged=1
for role in P S; do
  name="router-proof-$(echo "$role" | tr PS ps)"
  names="'$name'"; [ "$role" = P ] && names="'$name', '$RP_PADDR'"
  if [ "$RP_DRY" = 1 ]; then echo "[dry-run] $role: unpack $(("${#gate_modules[@]}" + "${#gate_support[@]}")) gate modules into ~/$WORK/gate"
  else tar -cf - "${archive_args[@]}" | on "$role" "rm -rf $WORK && mkdir -p $WORK/gate $WORK/state && tar -C $WORK/gate -xf -" || die "$role: staging failed"; fi
  on "$role" "cd $WORK && python3 -I -c \"import sys; sys.path.insert(0, 'gate'); from pathlib import Path; \
from model_gate_tls import ModelGateTls as T; sys.exit(not T.stage(T.ensure(Path('tls-src'), [$names]), Path('.')))\"" \
    || die "$role: the test certificates were not made"
  if [ "$RP_DRY" = 0 ]; then on "$role" "cat $WORK/tls-src/ca.pem" > "$RP_LOCAL/ca-$(echo "$role" | tr PS ps).pem" || die "$role: no CA"; fi
done

# placement.json: one fresh pair key; each node pins the other's test CA.
key=$(python3 -c 'import secrets; print(secrets.token_hex(32))')
ca_dir='$HOME/'"$WORK"
p_doc="{\"node_id\": \"P\", \"role\": \"primary\", \"capacity\": 12, \"models\": [\"router-proof-home-only\"],
 \"peers\": [{\"node_id\": \"S\", \"host\": \"$RP_SADDR\", \"port\": $RP_PORT, \"ca_file\": \"@CA@\",
 \"server_name\": \"router-proof-s\", \"key\": \"$key\"}]}"
s_doc="{\"node_id\": \"S\", \"role\": \"secondary\", \"key\": \"$key\", \"primary\": {\"node_id\": \"P\",
 \"host\": \"$RP_PADDR\", \"port\": $RP_PORT, \"ca_file\": \"@CA@\", \"server_name\": \"router-proof-p\"}}"
for pair in "P:s:$p_doc" "S:p:$s_doc"; do
  role=${pair%%:*}; rest=${pair#*:}; peer=${rest%%:*}; doc=${rest#*:}
  if [ "$RP_DRY" = 1 ]; then echo "[dry-run] $role: write placement.json (pinned CA of the other node, pair key)"; continue; fi
  on "$role" "umask 077; cat > $WORK/peer-ca.pem" < "$RP_LOCAL/ca-$peer.pem" || die "$role: CA copy failed"
  echo "$doc" | on "$role" "umask 077; sed \"s|@CA@|$ca_dir/peer-ca.pem|\" > $WORK/state/placement.json" || die "$role: placement.json"
done
for role in S P; do gate_up "$role" || die "$role: the proof gate did not start"; done
reach="import socket, sys; socket.create_connection((sys.argv[1], int(sys.argv[2])), 10).close()"
on P "python3 -c '$reach' '$RP_SADDR' $RP_PORT" || die "P cannot reach S's proof gate"
[ "$RP_DRY" = 1 ] || python3 -c "$reach" "$RP_PADDR" "$RP_PORT" || die "this host cannot reach P's proof gate"

# The bearer: RAGON_PROOF_TOKEN, else a key minted on the accounts primary (revoked at exit).
if [ -z "${RAGON_PROOF_TOKEN:-}" ] && [ "$RP_DRY" = 0 ]; then
  [ -n "$user" ] || die "set RAGON_PROOF_TOKEN or pass --user (a key named router-proof is minted)"
  RAGON_PROOF_TOKEN=$(on A "PATH=\$HOME/.local/bin:\$PATH ragon-admin node user key '$user' --name router-proof --json" \
    | python3 -c 'import json, sys; print(json.loads(sys.stdin.read())["key"])') || die "no key was minted"
  key_minted=1
fi
export RAGON_PROOF_TOKEN
[ "$RP_DRY" = 1 ] || (umask 077; printf '%s' "$RAGON_PROOF_TOKEN" > "$RP_LOCAL/token")  # for the TUI, never in argv

before=""; [ "$phase" = reboot ] && before=$(snapshot)
hooks=()
[ "$phase" = t17 ] || hooks=(--break "'$here/run.sh' _hook break-$phase" --mend "'$here/run.sh' _hook mend-$phase")
[ -z "$codex" ] || hooks+=(--on-ready "'$here/run.sh' _hook tui-ready" --on-paused "'$here/run.sh' _hook tui-paused")
driver=(python3 "$here/router_proof.py" --address "$RP_PADDR:$RP_PORT" --server-name router-proof-p
  --ca "$RP_LOCAL/ca-p.pem" --token-env RAGON_PROOF_TOKEN --thread "$thread" --wait "$wait_s" "${hooks[@]}")
if [ "$RP_DRY" = 1 ]; then
  echo "[dry-run] local: router_proof.py --address P:$RP_PORT --thread $thread --wait $wait_s (phase $phase)"
  for ((i = 0; i < ${#hooks[@]}; i += 2)); do "$here/run.sh" _hook "${hooks[i+1]##*_hook }"; done
  exit 0
fi
# The driver's lines carry no host; anything else it prints is masked to P and S.
"${driver[@]}" 2>&1 | mask
result=${PIPESTATUS[0]}

if [ "$phase" = reboot ]; then
  after=""
  for i in $(seq 40); do after=$(snapshot); [ "$after" = "$before" ] && break; sleep 30; done
  [ "$after" = "$before" ] && echo "PROOF PASS reboot: S's units and port 8000 are back as before" \
    || { echo "PROOF FAIL reboot: S's units or port 8000 differ after 20 min"; result=1; }
fi
exit "$result"
