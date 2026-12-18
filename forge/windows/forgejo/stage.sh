#!/usr/bin/env bash
# Lays out the forge as a Windows node installs it (forge/windows/README.md):
#
#   forge/windows/forgejo/stage.sh <windows-amd64|windows-arm64> <out dir> <forgejo.exe> <ragon-forge.exe|->
#
#   "-" leaves ragon-forge.exe out (built on the Windows box: cargo build --release).
#
#   <out>/ragon-forge.exe          the sidecar (ragon-rs/supervisor/sidecars/forge.json)
#   <out>/forge/forgejo.exe        build.sh's binary
#   <out>/forge/git/               MinGit's busybox flavour, unmodified (pinned, sum checked)
#   <out>/forge/bin/{sh,bash,env,awk}.exe   busybox under the names git and the hooks call
#                                  (git runs a `#!/usr/bin/env bash` hook as env.exe bash ...)
#   <out>/forge/SOURCE.txt         where the forge's corresponding source is (GPL): pin and patches
#   <out>/forge/LICENSES/          Forgejo's and MinGit's licences
#   <out>/SHA256SUMS               every staged file
#
# MinGit's system gitconfig turns core.autocrlf on and includes an installed Git's config; the forge
# never reads it (GIT_CONFIG_NOSYSTEM=1, src/forgejo.rs). MINGIT_CACHE names a folder for the zip.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
. "${RAGON_FORGE_PIN:-$here/forge.pin}"
target="${1:?target: windows-amd64 or windows-arm64}"
out="${2:?out dir}"
forgejo="${3:?forgejo.exe}"
manager="${4:?ragon-forge.exe or -}"
case "$target" in
    windows-amd64) zip="MinGit-$MINGIT_VERSION-busybox-64-bit.zip" sum="$MINGIT_BUSYBOX_64_SHA256" ;;
    windows-arm64) zip="MinGit-$MINGIT_VERSION-busybox-arm64.zip" sum="$MINGIT_BUSYBOX_ARM64_SHA256" ;;
    *) echo "::error::unknown target $target" >&2; exit 2 ;;
esac
for f in "$forgejo" "$manager"; do
    [[ "$f" == "-" || -f "$f" ]] || { echo "::error::$f is missing" >&2; exit 1; }
done
cache="${MINGIT_CACHE:-$out/.cache}"
mkdir -p "$cache"
if ! { [[ -f "$cache/$zip" ]] && echo "$sum  $cache/$zip" | sha256sum -c --quiet - 2>/dev/null; }; then
    curl -fsSL "https://github.com/git-for-windows/git/releases/download/$MINGIT_TAG/$zip" -o "$cache/$zip"
    echo "$sum  $cache/$zip" | sha256sum -c --quiet -
fi
rm -rf "$out/forge" "$out/ragon-forge.exe" "$out/SHA256SUMS"
mkdir -p "$out/forge/git" "$out/forge/bin" "$out/forge/LICENSES"
[[ "$manager" == "-" ]] || install -m 755 "$manager" "$out/ragon-forge.exe"
install -m 755 "$forgejo" "$out/forge/forgejo.exe"
unzip -q "$cache/$zip" -d "$out/forge/git"
busybox="$(find "$out/forge/git" -path '*/bin/busybox.exe' | head -n 1)"
[[ -n "$busybox" ]] || { echo "::error::$zip has no busybox.exe" >&2; exit 1; }
# busybox picks the applet from its own file name.
for name in sh bash env awk; do
    install -m 755 "$busybox" "$out/forge/bin/$name.exe"
done
cp "$out/forge/git/LICENSE.txt" "$out/forge/LICENSES/MinGit-LICENSE.txt"
if [[ -n "${FORGE_SOURCE_DIR:-}" && -f "$FORGE_SOURCE_DIR/LICENSE" ]]; then
    cp "$FORGE_SOURCE_DIR/LICENSE" "$out/forge/LICENSES/Forgejo-LICENSE.txt"
fi
{
    echo "Forgejo $FORGE_TAG ($FORGE_COMMIT) from $FORGE_REPO, GPL-3.0-or-later,"
    echo "built by forge/windows/forgejo/build.sh with these patches applied in order:"
    for patch in "$here"/patches/*.patch; do
        echo "  $(sha256sum "$patch" | cut -d' ' -f1)  ${patch##*/}"
    done
    echo "The patches and the build script are in the Ragon repository under forge/windows/forgejo/."
    echo "MinGit $MINGIT_VERSION ($MINGIT_TAG, $zip, sha-256 $sum), unmodified, GPL-2.0."
} > "$out/forge/SOURCE.txt"
(cd "$out" && { find forge -type f; [[ ! -f ragon-forge.exe ]] || echo ragon-forge.exe; } | LC_ALL=C sort | while IFS= read -r file; do sha256sum "$file"; done > SHA256SUMS)
echo "staged $target in $out ($(wc -l < "$out/SHA256SUMS") files)"
