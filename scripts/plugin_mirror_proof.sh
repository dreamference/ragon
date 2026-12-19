#!/usr/bin/env bash
# T18 with a real Codex (spec RS6): an UNMODIFIED codex lists the plugin catalogue and installs one plugin from a
# primary that serves the built mirror, inside a network namespace with loopback only (no route to the vendor).
#   scripts/plugin_mirror_proof.sh CODEX_BINARY [MIRROR_ARCHIVE]
# Without MIRROR_ARCHIVE the mirror is built from .github/release-plugins-mirror.json, as release-build.yml does.
# Needs bwrap (unprivileged), zstd and git; exit 0 = proof passed.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
codex="${1:?usage: plugin_mirror_proof.sh CODEX_BINARY [MIRROR_ARCHIVE]}"
python="${PYTHON:-python3}"
out="$(mktemp -d)"
mkdir "$out/dist" "$out/notes"
trap 'rm -rf "$out"' EXIT
archive="${2:-}"
if [ -z "$archive" ]; then
  "$python" "$here/scripts/plugin_mirror.py" build --pins "$here/.github/release-plugins-mirror.json" \
    --out "$out/dist" --notes-out "$out/notes/plugins-mirror-egress.txt" >/dev/null
  archive="$out/dist/plugins-mirror.tar.zst"
fi
"$python" "$here/scripts/plugin_mirror.py" verify "$archive"
exec bwrap --unshare-net --ro-bind / / --tmpfs /tmp --dev /dev --proc /proc \
  --ro-bind "$(dirname "$(readlink -f "$codex")")" "$(dirname "$(readlink -f "$codex")")" \
  --ro-bind "$(dirname "$(readlink -f "$archive")")" "$(dirname "$(readlink -f "$archive")")" \
  "$python" -I "$here/scripts/plugin_mirror_proof.py" --codex "$(readlink -f "$codex")" --archive "$(readlink -f "$archive")"
