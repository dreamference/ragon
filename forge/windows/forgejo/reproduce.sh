#!/usr/bin/env bash
# Builds the pinned forge twice from scratch, in two work folders, and compares the sums
# (forge/windows/README.md):  forge/windows/forgejo/reproduce.sh <target> <work dir> <out dir>
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
target="${1:?target}"; work="${2:?work dir}"; out="${3:?out dir}"
"$here/build.sh" "$target" "$work/one" "$out/one"
"$here/build.sh" "$target" "$work/two" "$out/two"
one="$(cut -d' ' -f1 "$out/one/forgejo-$target.exe.sha256")"
two="$(cut -d' ' -f1 "$out/two/forgejo-$target.exe.sha256")"
if [[ "$one" != "$two" ]]; then
    echo "::error::forgejo-$target.exe is not reproducible: $one vs $two" >&2
    exit 1
fi
echo "reproducible: forgejo-$target.exe $one"
