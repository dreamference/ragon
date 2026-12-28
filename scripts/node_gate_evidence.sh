#!/usr/bin/env bash
# Evidence files of the node acceptance gates (amd_linux_node_gate.sh, mac_node_gate.sh,
# mac_node_gate_client.sh): `<evidence dir>/G<n>.env`, KEY=VALUE lines.
#
# A gate accepts a file only when the gate's own fixed probe for that row recorded it, in this run,
# for this candidate: run provenance a hand-typed file, an arbitrary command's output or an earlier
# run's file does not have:
#   probe_cmd=scripts/node_gate_probes/G<n>.sh   probe_script=<sha256 of the probe>   probe_exit=0
#   probe_at=<UTC time>   probe_run=<NODE_GATE_RUN_ID>   probe_candidate=<NODE_GATE_CANDIDATE>
#   probe_digest=<sha256 of the other lines>
# The gate reads NODE_GATE_RUN_ID (one id per acceptance run) and NODE_GATE_CANDIDATE (the release
# under test) from its environment; a file recorded under other values is refused.
#
# Record one: runs scripts/node_gate_probes/G<n>.sh (the only command it runs) with NODE_GATE_RUN_ID and NODE_GATE_CANDIDATE set, keeps its stdout's KEY=VALUE
# lines, adds the provenance. A row with no probe script cannot be recorded and its check fails.
#   NODE_GATE_RUN_ID=<id> NODE_GATE_CANDIDATE=<v> scripts/node_gate_evidence.sh record DIR G12
# Add `mac` after the row to select G<n>-mac.sh. G12 and the shared long-row
# dispatchers (G15, G16, G19 and G20) use their unsuffixed filenames.
# Sourced by the gates: node_gate_prov_ok FILE.

node_gate_sha256() { if command -v sha256sum > /dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'; }

node_gate_body_digest() { grep -v '^probe_' "$1" | node_gate_sha256; }
# The evidence keys of a probe's raw output (what the .env must hold, and nothing else).
node_gate_keys() { grep -E '^[A-Za-z_][A-Za-z0-9_]*=' "$1" | grep -v '^probe_'; }

# node_gate_prov_ok FILE: 0 when FILE carries a successful run's provenance for its own content,
# for the current run and candidate.
node_gate_key() { awk -v k="$2=" 'index($0,k)==1{sub(/\r$/,"");print substr($0,length(k)+1);exit}' "$1"; }

node_gate_prov_ok() {
  local f="$1" dg out
  [ -f "$f" ] || return 1
  [ -n "${NODE_GATE_RUN_ID:-}" ] && [ -n "${NODE_GATE_CANDIDATE:-}" ] || return 1
  [ -n "$(node_gate_key "$f" probe_cmd)" ] && [ -n "$(node_gate_key "$f" probe_script)" ] || return 1
  [ "$(node_gate_key "$f" probe_exit)" = 0 ] || return 1
  [ -n "$(node_gate_key "$f" probe_at)" ] || return 1
  [ "$(node_gate_key "$f" probe_run)" = "$NODE_GATE_RUN_ID" ] || return 1
  [ "$(node_gate_key "$f" probe_candidate)" = "$NODE_GATE_CANDIDATE" ] || return 1
  # The digest is of the probe's raw output (G<n>.out, kept beside the file), and the file holds
  # exactly that output's keys: a key typed or changed afterwards does not match.
  out="${f%.env}.out"
  [ -f "$out" ] || return 1
  dg="$(node_gate_key "$f" probe_digest)"
  [ -n "$dg" ] && [ "$dg" = "$(node_gate_sha256 < "$out")" ] || return 1
  [ "$(node_gate_keys "$out" | node_gate_sha256)" = "$(node_gate_body_digest "$f")" ]
}

NODE_GATE_SHORT_DEFERRED='0.9.13 (#5250)'

# Rows a stage leaves to 0.9.13 (#5250). `release12` is what 0.9.12 is gated on: install and start
# (G1), pairing (G2, G3), an answer from the model (ANSWER) and a restart (G16; on a Mac the engine
# kill). Each moved row is named, so a row nobody named stays required.
node_gate_short_defers() {
  case "${stage:-full}:$1" in
    short:G19|short:G20) return 0 ;;
    release12:G4|release12:G5|release12:G6|release12:G7|release12:G8|release12:G9) return 0 ;;
    release12:G10|release12:G11|release12:G12|release12:G13|release12:G14|release12:G15) return 0 ;;
    release12:G17|release12:G18|release12:G19|release12:G20) return 0 ;;
    *) return 1 ;;
  esac
}

# The stages that judge Mac G16 on the engine kill and leave the power cut to 0.9.13.
node_gate_power_cut_deferred() { case "${stage:-full}" in short|release12) return 0 ;; *) return 1 ;; esac; }

# ANSWER (release12 only): the running model answers a question over the API. Needs: CURL, engine_url,
# work, dry_run, auth_token_file and record (the gate's own).
NODE_GATE_ANSWER_LIMIT_S=120
# The assistant's message without the blanks around it; the model's reasoning has a key of its own.
# A Mac has plutil and no python3, an AMD node has python3 (its probes need it). No reply: empty.
node_gate_reply() {
  if [ "$(uname -s)" = Darwin ]; then
    [ "$(plutil -extract choices.0.message.role raw -expect string -o - "$1" 2>/dev/null)" = assistant ] \
      && plutil -extract choices.0.message.content raw -expect string -o - "$1" 2>/dev/null
  else
    python3 -c 'import json, sys
message = json.load(open(sys.argv[1], encoding="utf-8"))["choices"][0]["message"]
if message["role"] == "assistant" and isinstance(message["content"], str): print(message["content"])' "$1" 2>/dev/null
  fi | awk '{ gsub(/^[[:space:]]+|[[:space:]]+$/, ""); if ($0 != "") text = text (text == "" ? "" : " ") $0 } END { print text }'
}
node_gate_answer() {
  local model hdr="$work/answer.hdr" out="$work/answer.json"
  if [ "$dry_run" -eq 1 ]; then record ANSWER dry "would ask the model at $engine_url for 17 times 3"; return; fi
  : > "$hdr"; chmod 600 "$hdr"
  if [ -n "$auth_token_file" ]; then
    awk 'NR==1 { sub(/\r$/, ""); printf "Authorization: Bearer %s\n", $0 }' "$auth_token_file" > "$hdr" \
      || { record ANSWER fail "cannot read the token file"; return; }
  fi
  model="$("$CURL" -fsS --max-time 5 "$engine_url/v1/models" 2>/dev/null | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  if [ -z "$model" ]; then rm -f "$hdr"; record ANSWER fail "no model at $engine_url/v1/models"; return; fi
  if ! "$CURL" -fsS --max-time "$NODE_GATE_ANSWER_LIMIT_S" -H "Content-Type: application/json" -H @"$hdr" \
    -d "{\"model\":\"$model\",\"messages\":[{\"role\":\"user\",\"content\":\"What is 17 times 3? Reply with the number only.\"}],\"max_tokens\":2048,\"temperature\":0}" \
    "$engine_url/v1/chat/completions" > "$out" 2> "$work/answer.err"; then
    rm -f "$hdr"; record ANSWER fail "no answer: $(tail -n 1 "$work/answer.err")"; return
  fi
  rm -f "$hdr"
  if [ "$(node_gate_reply "$out")" = 51 ]; then
    record ANSWER pass "$model answered 17 times 3 with 51"
  else
    record ANSWER fail "$model did not answer 17 times 3 with 51"
  fi
}

# node_gate_prepare: the gate (not its caller) runs the checked-in probe of every row that has one,
# under its own run id, into a work copy of the evidence; supplied files for those rows are dropped.
# Rows without a probe keep the supplied file, which must still carry this run's provenance.
# Needs: work, dry_run, evidence_dir, candidate (the gate's variables); sets evidence_dir.
node_gate_prepare() {
  local here eff probe row name platform="${1:-amd}"
  [ "${dry_run:-0}" -eq 1 ] && return 0
  here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  [ -n "${NODE_GATE_RUN_ID:-}" ] || NODE_GATE_RUN_ID="gate-$$-$(date +%s)-$RANDOM"
  NODE_GATE_CANDIDATE="${NODE_GATE_CANDIDATE:-${candidate:-}}"
  export NODE_GATE_RUN_ID NODE_GATE_CANDIDATE
  eff="$work/evidence"
  mkdir -p "$eff"
  if [ -n "${evidence_dir:-}" ] && [ -d "$evidence_dir" ]; then cp -R "$evidence_dir"/. "$eff"/ 2> /dev/null; fi
  for probe in "$here"/node_gate_probes/G*.sh; do
    [ -x "$probe" ] || continue
    name="$(basename "$probe" .sh)"
    case "$platform:$name" in
      *:G12|mac:G15|mac:G16|mac:G19|mac:G20) row="$name" ;;
      mac:G[0-9]*-mac) row="${name%-mac}" ;;
      amd:G[0-9]*) case "$name" in *-*) continue ;; esac; row="$name" ;;
      *) continue ;;
    esac
    node_gate_short_defers "$row" && continue
    # Mac G16 uses the live engine restart check without the power-cut journal.
    if [ "$platform:$row" = mac:G16 ] && node_gate_power_cut_deferred; then continue; fi
    if [ "$platform" = mac ] && [ "${stage:-full}" = preview ]; then
      case " ${ENGINE_CHECKS:-} " in *" $row "*) continue ;; esac
    fi
    rm -f "$eff/$row.env" "$eff/$row.out"
    # A failed measurement leaves its raw output for diagnosis and no gate evidence.
    node_gate_record "$eff" "$row" "$platform" > /dev/null || rm -f "$eff/$row.env"
  done
  evidence_dir="$eff"
}

node_gate_record() {
  local dir="$1" check="$2" platform="${3:-amd}" name="$2" probes script out rc here
  case "$platform:$check" in
    amd:G*|mac:G12|mac:G15|mac:G16|mac:G19|mac:G20|shared:G12) ;;
    mac:G*) name="$check-mac" ;;
    *) echo "invalid probe platform or row: $platform $check" >&2; return 2 ;;
  esac
  case "$check" in *[!G0-9]*|G|'') echo "invalid probe row: $check" >&2; return 2 ;; esac
  here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  probes="$here/node_gate_probes"
  script="$probes/$name.sh"
  [ -n "${NODE_GATE_RUN_ID:-}" ] && [ -n "${NODE_GATE_CANDIDATE:-}" ] || { echo "set NODE_GATE_RUN_ID and NODE_GATE_CANDIDATE" >&2; return 2; }
  [ -x "$script" ] || { echo "no probe for $check ($script)" >&2; return 2; }
  mkdir -p "$dir" || return 2
  out="$(mktemp)" || return 2
  rc=0
  "$script" > "$out" || rc=$?
  mv "$out" "$dir/$check.out"
  node_gate_keys "$dir/$check.out" > "$dir/$check.env.tmp"
  {
    cat "$dir/$check.env.tmp"
    echo "probe_cmd=node_gate_probes/$name.sh"
    echo "probe_script=$(node_gate_sha256 < "$script")"
    echo "probe_exit=$rc"
    echo "probe_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "probe_run=$NODE_GATE_RUN_ID"
    echo "probe_candidate=$NODE_GATE_CANDIDATE"
    echo "probe_digest=$(node_gate_sha256 < "$dir/$check.out")"
  } > "$dir/$check.env"
  rm -f "$dir/$check.env.tmp"
  return "$rc"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  case "${1:-}" in
    record) shift; node_gate_record "$@" ;;
    *) echo "usage: node_gate_evidence.sh record DIR G<n> [amd|mac]   (NODE_GATE_RUN_ID, NODE_GATE_CANDIDATE set)" >&2; exit 2 ;;
  esac
fi
