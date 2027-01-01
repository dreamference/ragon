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

node_gate_short_defers() {
  [ "${stage:-full}" = short ] || return 1
  case "$1" in G19|G20) return 0 ;; *) return 1 ;; esac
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
      amd:G2) continue ;; # The LAN client records this row.
      *:G12|mac:G15|mac:G16|mac:G19|mac:G20) row="$name" ;;
      mac:G[0-9]*-mac) row="${name%-mac}" ;;
      amd:G[0-9]*) case "$name" in *-*) continue ;; esac; row="$name" ;;
      *) continue ;;
    esac
    node_gate_short_defers "$row" && continue
    # Mac short G16 uses the live engine restart check without the power-cut journal.
    if [ "${stage:-full}" = short ] && [ "$platform:$row" = mac:G16 ]; then continue; fi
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
