#!/usr/bin/env bash
# The nightly dry run's egress audit (tracker #108): `ragon-admin audit egress --tui` and `--web`
# under real strace on the freshly built ragon, the model a stand-in on loopback, must pass (exit 0);
# then a negative control for both `--tui` and `--web`: the same audit with the stand-in making the
# session connect to an external address (TEST-NET-1, 192.0.2.1:9, never routed) must FAIL with
# exit 1 and report `192.0.2.1:9`, so a green run proves each mode traces its children and catches
# an external connect. Needs bubblewrap, strace, pexpect and pyte, and ragon-admin on PATH.
set -u
port="${EGRESS_AUDIT_STUB_PORT:-18799}"
stub="$(dirname "$0")/../.github/scripts/stub_model_server.py"
work="$(mktemp -d)"
stub_pid=""
stop_stub() {
  if [[ -n "$stub_pid" ]]; then
    kill "$stub_pid" 2>/dev/null || true
    wait "$stub_pid" 2>/dev/null || true
    stub_pid=""
  fi
}
trap 'stop_stub; rm -rf "$work"' EXIT
export DREAMFERENCE_VLLM_HOST="http://127.0.0.1:$port"
failed=0
target="192.0.2.1:9"
inject_connect="python3 -c \"import socket; s = socket.socket(); s.settimeout(0.5); s.connect_ex(('192.0.2.1', 9))\""

start_stub() {
  stop_stub
  python3 "$stub" "$port" "$@" 2>"$work/stub.log" &
  stub_pid=$!
  for _ in $(seq 1 50); do
    curl -fsS "http://127.0.0.1:$port/v1/models" >/dev/null 2>&1 && return 0
    sleep 0.2
  done
  echo "the stand-in model server did not start"; cat "$work/stub.log"; exit 2
}

start_stub
for mode in --tui --web; do
  ragon-admin audit egress "$mode" > "$work/audit$mode.log" 2>&1
  code=$?
  tail -n 25 "$work/audit$mode.log"
  if [[ $code -ne 0 ]]; then
    echo "::error::ragon-admin audit egress $mode exited $code (0 expected)"
    failed=1
  fi
done

# Negative control: an external connect injected through each mode's shell tool must be caught.
start_stub --shell-call "$inject_connect"
for mode in --tui --web; do
  ragon-admin audit egress "$mode" > "$work/control$mode.log" 2>&1
  code=$?
  tail -n 25 "$work/control$mode.log"
  if [[ $code -ne 1 ]]; then
    echo "::error::the negative control for $mode (an injected external connect) exited $code, 1 expected: the audit cannot see an external connect"
    failed=1
  elif ! grep -Fq "$target" "$work/control$mode.log"; then
    echo "::error::the negative control for $mode exited 1 without reporting $target"
    failed=1
  fi
done
exit "$failed"
