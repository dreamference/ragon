#!/usr/bin/env bash
# ADV-P1 (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md section 10, row AD9) on one platform's gate box,
# against the stub advisor: a session consults and gets the answer; with the stub made slow, the
# consult ends at its wait limit. No model server, no GPU, no node home: everything lives in one work
# directory that is removed at the end (--keep leaves it).
#
#   scripts/advise_p1_gate.sh [--branch NAME] [--repo URL] [--work DIR] [--keep] [--source DIR]
#
# --source DIR uses an existing checkout instead of a fresh clone. Needs git, cargo and bash.
# Prints PASS/FAIL per step and exits 1 when any step failed.
set -u
BRANCH="${ADV_P1_BRANCH:-next/0.9.11}"
REPO="${ADV_P1_REPO:-https://github.com/dreamference/ragon.git}"
WORK=""; KEEP=0; SOURCE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --branch) BRANCH="$2"; shift 2;;
    --repo) REPO="$2"; shift 2;;
    --work) WORK="$2"; shift 2;;
    --source) SOURCE="$2"; shift 2;;
    --keep) KEEP=1; shift;;
    *) echo "usage: $0 [--branch NAME] [--repo URL] [--work DIR] [--keep] [--source DIR]" >&2; exit 2;;
  esac
done
[ -n "$WORK" ] || WORK="$(mktemp -d "${TMPDIR:-/tmp}/advise-p1.XXXXXX")"
mkdir -p "$WORK"
FAILS=0; STUB_PID=""; STUB2_PID=""
step() { # step NAME STATUS DETAIL
  if [ "$2" = ok ]; then echo "PASS $1: $3"; else echo "FAIL $1: $3"; FAILS=$((FAILS+1)); fi
}
cleanup() {
  [ -n "$STUB_PID" ] && kill "$STUB_PID" 2>/dev/null
  [ -n "$STUB2_PID" ] && kill "$STUB2_PID" 2>/dev/null
  if [ "$KEEP" = 0 ]; then rm -rf "$WORK"; echo "work directory removed"; else echo "work directory kept: $WORK"; fi
}
trap cleanup EXIT
export CODEX_HOME="$WORK/codex-home"; mkdir -p "$CODEX_HOME"
export RAGON_ADVISOR_HOME="$WORK/node-home"; mkdir -p "$RAGON_ADVISOR_HOME"
echo "platform: $(uname -sm); work: $WORK"

# 0. the source and the build
if [ -n "$SOURCE" ]; then SRC="$SOURCE"; else
  SRC="$WORK/src"
  if git clone --quiet --depth 1 --branch "$BRANCH" "$REPO" "$SRC" >"$WORK/clone.log" 2>&1; then
    step clone ok "$BRANCH $(git -C "$SRC" rev-parse --short HEAD)"
  else step clone fail "see $WORK/clone.log: $(tail -n 2 "$WORK/clone.log")"; exit 1; fi
fi
# the crate takes serde_json, toml and reqwest from its workspace (the codex tree the launcher builds
# in): a one-member workspace around a copy of it builds the same code without that tree. safegit, the
# hardened git it runs, and remote-node (with what that takes by path) are its path dependencies
mkdir -p "$WORK/ws" && cp -R "$SRC/ragon-rs/advise" "$SRC/ragon-rs/safegit" "$SRC/ragon-rs/remote-node" "$SRC/ragon-rs/supervisor" "$SRC/ragon-rs/airgapped" "$SRC/ragon-rs/log" "$SRC/ragon-rs/node-package" "$SRC/ragon-rs/telemetry-store" "$SRC/ragon-rs/vectors" "$WORK/ws/" && rm -rf "$WORK/ws"/{advise,safegit,remote-node,supervisor,airgapped,log,node-package,telemetry-store,vectors}/target
printf '[workspace]\nmembers = ["advise"]\nexclude = ["safegit", "remote-node", "supervisor", "airgapped", "log", "node-package", "telemetry-store"]\nresolver = "2"\n[workspace.dependencies]\nserde_json = "1"\ntoml = "0.9"\nreqwest = { version = "0.12", default-features = false }\nsha2 = "0.10"\ntokio = "1"\nlibc = "0.2"\ntempfile = "3"\n' >"$WORK/ws/Cargo.toml"
if (cd "$WORK/ws" && CARGO_TARGET_DIR="$WORK/target" cargo build --release -p ragon-advise --bins >"$WORK/build.log" 2>&1); then
  step build ok "ragon-advise-stub and ragon-advise-probe"
else step build fail "$(tail -n 3 "$WORK/build.log" | cut -c1-200)"; exit 1; fi
EXT=""; case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) EXT=".exe";; esac
STUB="$WORK/target/release/ragon-advise-stub$EXT"; PROBE="$WORK/target/release/ragon-advise-probe$EXT"

start_stub() { # start_stub MODE LOGFILE [answer files...] -> sets URL and PID
  local mode="$1" log="$2"; shift 2
  local args=(--mode "$mode"); for f in "$@"; do args+=(--answer "$f"); done
  "$STUB" "${args[@]}" >"$log" 2>&1 &
  PID=$!; disown "$PID" 2>/dev/null
  local i=0; URL=""
  while [ $i -lt 50 ]; do URL="$(head -n 1 "$log" 2>/dev/null)"; case "$URL" in http://127.0.0.1:*) return 0;; esac; sleep 0.1; i=$((i+1)); done
  return 1
}

# the scripted answers: one for the by-hand consult, one for the Stop hook
printf '%s' '{"verdict":"revise","findings":[{"file":"src/parser.py","line":12,"text":"p1-by-hand-marker an empty string reaches split()"}],"next_step":"guard the empty case"}' >"$WORK/a1.json"
printf '%s' '{"verdict":"revise","findings":[{"file":"src/cli.py","line":3,"text":"p1-hook-marker the flag is never read"}],"next_step":"read the flag"}' >"$WORK/a2.json"

# a hook's rollout (one finished turn with a patch and a passing test) and its input
cat >"$WORK/rollout.jsonl" <<'R'
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"add the flag"}]}}
{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"p","input":"*** Begin Patch\n*** Update File: src/cli.py\n@@\n-a\n+b\n*** End Patch"}}
{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"t","arguments":"{\"cmd\":\"pytest\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"t","output":"Process exited with code 0\nOutput:\n1 passed"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}}
R
mkdir -p "$WORK/cwd"
hook_input() { printf '{"session_id":"%s","transcript_path":"%s","cwd":"%s","stop_hook_active":false}' "$1" "$WORK/rollout.jsonl" "$WORK/cwd"; }

# 1. a session consults and gets the answer
if start_stub normal "$WORK/stub1.log" "$WORK/a1.json" "$WORK/a2.json"; then STUB_PID=$PID; step stub-up ok "$URL"; else step stub-up fail "no address"; exit 1; fi
export RAGON_ADVISOR_URL="$URL" RAGON_ADVISOR_WAIT_MS=60000 RAGON_ADVISOR_QUEUE_WAIT_MS=5000
out="$(cd "$WORK/cwd" && "$PROBE" ask "does the parser handle empty input?" 2>&1)"; rc=$?
if [ $rc = 0 ] && printf '%s' "$out" | grep -q "p1-by-hand-marker"; then step consult-answer ok "got the stub's finding"; else step consult-answer fail "rc=$rc: $(printf '%s' "$out" | head -c 300)"; fi
out="$("$PROBE" hook Stop <<<"$(hook_input p1)" 2>&1)"; rc=$?
if [ $rc = 0 ] && printf '%s' "$out" | grep -q "p1-hook-marker"; then step consult-hook ok "Stop hook returned the stub's finding"; else step consult-hook fail "rc=$rc: $(printf '%s' "$out" | head -c 300)"; fi
calls="$RAGON_ADVISOR_HOME/calls.jsonl"
if [ -f "$calls" ] && [ "$(grep -c answered "$calls")" -ge 2 ]; then step call-record ok "$(grep -c answered "$calls") answered calls recorded"; else step call-record fail "no answered records in $calls"; fi
kill "$STUB_PID" 2>/dev/null; STUB_PID=""

# 2. the slow stub: the wait ends at the limit
LIMIT_MS=4000
if start_stub never "$WORK/stub2.log"; then STUB2_PID=$PID; else step stub-slow-up fail "no address"; exit 1; fi
export RAGON_ADVISOR_URL="$URL" RAGON_ADVISOR_WAIT_MS=$LIMIT_MS
rm -f "$calls"
t0=$(date +%s); out="$("$PROBE" hook Stop <<<"$(hook_input p1-slow)" 2>&1)"; rc=$?; took=$(( $(date +%s) - t0 ))
limit_s=$((LIMIT_MS/1000))
if [ -z "$out" ] && [ $took -ge $((limit_s-1)) ] && [ $took -le $((limit_s+30)) ]; then step slow-hook ok "no output, ended after ${took}s (limit ${limit_s}s, bound +30s)"; else step slow-hook fail "took ${took}s rc=$rc out=$(printf '%s' "$out" | head -c 200)"; fi
t0=$(date +%s); out="$("$PROBE" ask "anything?" 2>&1)"; rc=$?; took=$(( $(date +%s) - t0 ))
if [ $rc = 1 ] && [ $took -ge $((limit_s-1)) ] && [ $took -le $((limit_s+30)) ]; then step slow-ask ok "no advice, ended after ${took}s: $(printf '%s' "$out" | head -c 120)"; else step slow-ask fail "took ${took}s rc=$rc out=$(printf '%s' "$out" | head -c 200)"; fi
if [ -f "$calls" ] && grep -q -i "timeout\|timed" "$calls"; then step timeout-record ok "$(head -c 200 "$calls" | head -n 1)"; else step timeout-record fail "no timeout record: $(head -c 200 "$calls" 2>/dev/null)"; fi

echo "ADV-P1 on $(uname -sm): $([ $FAILS = 0 ] && echo PASS || echo "FAIL ($FAILS steps)")"
[ $FAILS = 0 ]
