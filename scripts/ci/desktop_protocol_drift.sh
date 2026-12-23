#!/usr/bin/env bash
# The Work window's TypeScript protocol types (desktop/ui/src/protocol) must equal what the ragon
# this build compiled generates: `ragon app-server generate-ts --experimental` into a scratch
# folder, then diff. The pytest drift checks read the unpatched upstream schema and skip in CI
# without the codex submodule; this one asks the patched binary itself (fake-tests audit row 100).
# Usage: scripts/ci/desktop_protocol_drift.sh <ragon> [<protocol dir>]
set -euo pipefail
ragon="${1:?usage: desktop_protocol_drift.sh <ragon> [protocol dir]}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
committed="${2:-$repo/desktop/ui/src/protocol}"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
"$ragon" app-server generate-ts --experimental --out "$out" > /dev/null
if ! diff -ru "$committed" "$out" > "$out.diff"; then
  head -n 80 "$out.diff"
  rm -f "$out.diff"
  echo "desktop/ui/src/protocol differs from what this ragon generates: run '$ragon app-server generate-ts --experimental --out desktop/ui/src/protocol' and commit" >&2
  exit 1
fi
rm -f "$out.diff"
echo "desktop protocol types match the ragon app-server"
