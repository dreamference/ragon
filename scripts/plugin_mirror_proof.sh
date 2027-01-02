#!/usr/bin/env bash
# T18 with a real Codex (spec RS6, F13): an UNMODIFIED codex lists the plugin catalogue and installs
# one plugin from a primary that serves the checked mirror archive, inside a network namespace with
# loopback only (no route to the vendor, no implicit build or fetch).
#   scripts/plugin_mirror_proof.sh CODEX_BINARY MIRROR_ARCHIVE
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ "$#" -ne 2 ] || [ -z "${1:-}" ] || [ -z "${2:-}" ]; then
  echo "own copy missing, old or damaged: plugins-copy (usage: plugin_mirror_proof.sh CODEX_BINARY MIRROR_ARCHIVE)" >&2
  exit 1
fi
codex="$1"
archive="$2"
if [ ! -f "$archive" ] || [ -L "$archive" ]; then
  echo "own copy missing, old or damaged: plugins-copy (archive missing or link)" >&2
  exit 1
fi
python="${PYTHON:-python3}"
if ! verify_err="$("$python" "$here/scripts/plugin_mirror.py" verify "$archive" 2>&1)"; then
  printf 'own copy missing, old or damaged: plugins-copy (%s)\n' "${verify_err:-archive verification failed}" >&2
  exit 1
fi
codex_path="$(readlink -f "$codex")"
archive_path="$(readlink -f "$archive")"
bwrap --unshare-net --ro-bind / / --tmpfs /tmp --dev /dev --proc /proc \
  --ro-bind "$(dirname "$codex_path")" "$(dirname "$codex_path")" \
  --ro-bind "$(dirname "$archive_path")" "$(dirname "$archive_path")" \
  "$python" -I "$here/scripts/plugin_mirror_proof.py" --codex "$codex_path" --archive "$archive_path"
