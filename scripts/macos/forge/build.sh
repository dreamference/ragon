#!/usr/bin/env bash
# Builds the pinned forge for macOS on Apple silicon, reproducibly (M2, docs/dev/macos-forge.md):
#
#   scripts/macos/forge/build.sh <work dir> <out dir>      DRY_RUN=1 prints the plan only
#
# Fetches Go at the pinned version and checks its sum, clones the pinned tag and checks the commit
# against the pin (a moved tag fails), builds with -trimpath, no VCS stamp, a fixed build time
# (the tag commit's) and the sqlite tags, and writes <out dir>/forgejo and forgejo.sha256.
# Two runs from the same pin give the same sha-256 (reproduce.sh compares them).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"

work="${1:?work dir}"
out="${2:?out dir}"
refuse_unpinned
src="$work/forgejo-src"
goroot="$work/go"
tarball="go$GO_VERSION.darwin-arm64.tar.gz"

step mkdir -p "$work" "$out"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ curl -fsSL https://go.dev/dl/$tarball -o $work/$tarball"
    echo "+ check sha-256 of $tarball is $GO_DARWIN_ARM64_SHA256"
else
    curl -fsSL "https://go.dev/dl/$tarball" -o "$work/$tarball"
    echo "$GO_DARWIN_ARM64_SHA256  $work/$tarball" | shasum -a 256 -c -
fi
step tar -xzf "$work/$tarball" -C "$work"
step git clone --quiet --depth 1 -c advice.detachedHead=false --branch "$FORGE_TAG" "$FORGE_REPO" "$src"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ check HEAD of $src is $FORGE_COMMIT"
else
    head="$(git -C "$src" rev-parse HEAD)"
    [[ "$head" == "$FORGE_COMMIT" ]] || { echo "::error::$FORGE_TAG is $head, the pin says $FORGE_COMMIT"; exit 1; }
fi
epoch="${SOURCE_DATE_EPOCH:-}"
if [[ -z "$epoch" && "${DRY_RUN:-0}" != "1" ]]; then epoch="$(git -C "$src" log -1 --format=%ct)"; fi
export SOURCE_DATE_EPOCH="${epoch:-0}" GOROOT="$goroot" GOTOOLCHAIN=local CGO_ENABLED=1 TZ=UTC
export PATH="$goroot/bin:$PATH" GOOS=darwin GOARCH=arm64 MACOSX_DEPLOYMENT_TARGET=14.0
# Forgejo's Makefile builds the frontend, then the binary.
step make -C "$src" -j4 build TAGS="$FORGE_TAGS" FORGEJO_VERSION="${FORGE_TAG#v}" \
    EXTRA_GOFLAGS="-trimpath -buildvcs=false"
step install -m 755 "$src/forgejo" "$out/forgejo"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ shasum -a 256 $out/forgejo > $out/forgejo.sha256"
else
    (cd "$out" && shasum -a 256 forgejo > forgejo.sha256)
    cat "$out/forgejo.sha256"
fi
