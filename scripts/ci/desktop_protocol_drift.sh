#!/usr/bin/env bash
# The Work window's TypeScript protocol types (desktop/ui/src/protocol) must equal what the ragon
# this build compiled generates: `ragon app-server generate-ts --experimental` into a scratch
# folder, then `diff -ru` (tracker #22 / fake-tests audit row 102).
# Usage: scripts/ci/desktop_protocol_drift.sh <ragon> [<protocol dir>]
set -euo pipefail
ragon="${1:?usage: desktop_protocol_drift.sh <ragon> [protocol dir]}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
committed="${2:-$repo/desktop/ui/src/protocol}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
out="$work/protocol"
home="$work/home"
diff_out="$work/protocol.diff"
mkdir -p "$out" "$home/.ragon"
# `ragon app-server generate-ts` needs no model server, yet the launcher treats every `app-server`
# invocation without `RAGON_UPSTREAM_TESTS=1` as needing a live node (`ragon-rs/src/lib.rs:needs_model`).
HOME="$home" CODEX_HOME="$home/.ragon" DREAMFERENCE_VLLM_HOST="http://127.0.0.1:9" RAGON_UPSTREAM_TESTS=1 \
  "$ragon" app-server generate-ts --experimental --out "$out" > /dev/null
if ! diff -ru "$committed" "$out" > "$diff_out"; then
  head -n 80 "$diff_out"
  echo "desktop/ui/src/protocol differs from what this ragon generates: run '$ragon app-server generate-ts --experimental --out desktop/ui/src/protocol' and commit" >&2
  exit 1
fi
echo "desktop protocol types match the ragon app-server"
