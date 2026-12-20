#!/usr/bin/env bash
# Evidence files of the node acceptance gates (amd_linux_node_gate.sh, mac_node_gate.sh,
# mac_node_gate_client.sh): `<evidence dir>/G<n>.env`, KEY=VALUE lines.
#
# A gate accepts a file only with run provenance, so one typed by hand (or left from another run)
# fails its check instead of passing it:
#   probe_cmd=<the command that ran>   probe_exit=0   probe_at=<UTC time>   probe_digest=<sha256 of the other lines>
#
# Record one (runs the command, keeps its stdout's KEY=VALUE lines, adds the provenance; exits with
# the command's status, the file is written either way and a non-zero probe_exit is refused):
#   scripts/node_gate_evidence.sh record DIR G12 -- ./probe-sidecars.sh
# Sourced by the gates: node_gate_prov_ok FILE.

node_gate_sha256() { if command -v sha256sum > /dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'; }

node_gate_body_digest() { grep -v '^probe_' "$1" | node_gate_sha256; }

# node_gate_prov_ok FILE: 0 when FILE carries a successful run's provenance for its own content.
node_gate_prov_ok() {
  local f="$1" cmd rc at dg
  [ -f "$f" ] || return 1
  cmd="$(awk 'index($0,"probe_cmd=")==1{sub(/\r$/,"");print substr($0,11);exit}' "$f")"
  rc="$(awk 'index($0,"probe_exit=")==1{sub(/\r$/,"");print substr($0,12);exit}' "$f")"
  at="$(awk 'index($0,"probe_at=")==1{sub(/\r$/,"");print substr($0,10);exit}' "$f")"
  dg="$(awk 'index($0,"probe_digest=")==1{sub(/\r$/,"");print substr($0,14);exit}' "$f")"
  [ -n "$cmd" ] && [ "$rc" = 0 ] && [ -n "$at" ] && [ -n "$dg" ] && [ "$dg" = "$(node_gate_body_digest "$f")" ]
}

node_gate_record() {
  local dir="$1" check="$2" out rc
  shift 2
  [ "${1:-}" = -- ] && shift
  [ $# -gt 0 ] || { echo "usage: node_gate_evidence.sh record DIR G<n> -- COMMAND..." >&2; return 2; }
  mkdir -p "$dir" || return 2
  out="$(mktemp)" || return 2
  "$@" > "$out" 2> /dev/null
  rc=$?
  {
    grep -E '^[A-Za-z_][A-Za-z0-9_]*=' "$out" | grep -v '^probe_'
  } > "$dir/$check.env.tmp"
  rm -f "$out"
  {
    cat "$dir/$check.env.tmp"
    echo "probe_cmd=$*"
    echo "probe_exit=$rc"
    echo "probe_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "probe_digest=$(node_gate_body_digest "$dir/$check.env.tmp")"
  } > "$dir/$check.env"
  rm -f "$dir/$check.env.tmp"
  return "$rc"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  case "${1:-}" in
    record) shift; node_gate_record "$@" ;;
    *) echo "usage: node_gate_evidence.sh record DIR G<n> -- COMMAND..." >&2; exit 2 ;;
  esac
fi
