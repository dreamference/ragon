#!/usr/bin/env bash
# Builds the pinned forge for a native target, reproducibly (forge/windows/README.md):
#
#   forge/windows/forgejo/build.sh <target> <work dir> <out dir>     target: windows-amd64 | windows-arm64
#   DRY_RUN=1 prints the plan only.
#
# Fetches Go and zig at the pinned versions and checks their sums, clones the pinned tag and checks
# its commit (a moved tag fails), applies patches/ in order, then runs upstream's Makefile (frontend
# and backend) with the Linux image's tags, -trimpath, no VCS stamp and the tag commit's time, zig cc
# as the C compiler. Writes <out dir>/forgejo-<target>.exe and its .sha256. Two runs from the same
# pin give the same sum (reproduce.sh). Runs on a Linux build host (x86_64 or aarch64) with git,
# curl, make, xz, python3 and Node $NODE_MAJOR on PATH.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# RAGON_FORGE_PIN names another pin file (the tests use one with a local repository).
. "${RAGON_FORGE_PIN:-$here/forge.pin}"
target="${1:?target: windows-amd64 or windows-arm64}"
work="${2:?work dir}"
out="${3:?out dir}"
case "$target" in
    windows-amd64) goarch=amd64 zarch=x86_64 ;;
    windows-arm64) goarch=arm64 zarch=aarch64 ;;
    *) echo "::error::unknown target $target" >&2; exit 2 ;;
esac
case "$(uname -m)" in
    x86_64) host=amd64 zhost=x86_64 go_sum="$GO_LINUX_AMD64_SHA256" zig_sum="$ZIG_X86_64_LINUX_SHA256" ;;
    aarch64|arm64) host=arm64 zhost=aarch64 go_sum="$GO_LINUX_ARM64_SHA256" zig_sum="$ZIG_AARCH64_LINUX_SHA256" ;;
    *) echo "::error::unsupported build host $(uname -m)" >&2; exit 2 ;;
esac
[[ "$FORGE_COMMIT" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::FORGE_COMMIT is not a 40-character sha" >&2; exit 2; }
step() {
    if [[ "${DRY_RUN:-0}" == "1" ]]; then printf '+'; printf ' %q' "$@"; printf '\n'; else "$@"; fi
}
fetch() {  # fetch <url> <file> <sha256>
    if [[ "${DRY_RUN:-0}" == "1" ]]; then echo "+ fetch $1 and check sha-256 $3"; return; fi
    [[ -f "$2" ]] && echo "$3  $2" | sha256sum -c --quiet - 2>/dev/null && return
    curl -fsSL "$1" -o "$2"
    echo "$3  $2" | sha256sum -c --quiet -
}
clone() {  # A connection that the server cuts (HTTP/2 CANCEL) ends git: three tries, each from nothing.
    local try
    for try in 1 2 3; do
        step rm -rf "$work/src"
        step git clone --quiet --depth 1 -c advice.detachedHead=false --branch "$FORGE_TAG" "$FORGE_REPO" "$work/src" && return
        [[ "$try" == 3 ]] || { echo "::warning::cloning $FORGE_REPO failed (try $try of 3)" >&2; sleep "$((try * ${CLONE_WAIT:-10}))"; }
    done
    echo "::error::$FORGE_REPO could not be cloned" >&2
    return 1
}
step mkdir -p "$work" "$out"
gotar="$work/go$GO_VERSION.linux-$host.tar.gz"
zigtar="$work/zig-$zhost-linux-$ZIG_VERSION.tar.xz"
fetch "https://go.dev/dl/${gotar##*/}" "$gotar" "$go_sum"
fetch "https://ziglang.org/download/$ZIG_VERSION/${zigtar##*/}" "$zigtar" "$zig_sum"
step rm -rf "$work/go" "$work/zig"
step tar -xzf "$gotar" -C "$work"
step mkdir -p "$work/zig"
step tar -xJf "$zigtar" -C "$work/zig" --strip-components=1
clone
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ check HEAD of $work/src is $FORGE_COMMIT"
else
    head="$(git -C "$work/src" rev-parse HEAD)"
    [[ "$head" == "$FORGE_COMMIT" ]] || { echo "::error::$FORGE_TAG is $head, the pin says $FORGE_COMMIT" >&2; exit 1; }
fi
for patch in "$here"/patches/*.patch; do
    step git -C "$work/src" -c user.name=forge-build -c user.email=forge-build@invalid apply --whitespace=nowarn "$patch"
done
epoch="${SOURCE_DATE_EPOCH:-}"
if [[ -z "$epoch" && "${DRY_RUN:-0}" != "1" ]]; then epoch="$(git -C "$work/src" log -1 --format=%ct)"; fi
# zig cc is found on PATH; go still hashes its absolute path (the work dir) into the build id,
# which LDFLAGS below leaves empty.
export SOURCE_DATE_EPOCH="${epoch:-0}" GOROOT="$work/go" GOTOOLCHAIN=local TZ=UTC LC_ALL=C \
    GOPATH="$work/gopath" GOCACHE="$work/gocache" GOFLAGS="-p=${JOBS:-8}" \
    ZIG_GLOBAL_CACHE_DIR="$work/zigcache" ZIG_LOCAL_CACHE_DIR="$work/zigcache" \
    PATH="$work/go/bin:$work/zig:$PATH" GOOS=windows GOARCH="$goarch" CGO_ENABLED=1 \
    CC="zig cc -target $zarch-windows-gnu" CXX="zig c++ -target $zarch-windows-gnu"
# The tag is checked out, so the Makefile's `git describe` gives 15.0.11+gitea-<compatibility>, the
# version the Linux image reports. The frontend is platform-independent; the backend embeds it.
# LDFLAGS from the environment goes in front of the Makefile's own: an empty Go build id, because
# go hashes the C compiler's absolute path (the work dir) into it.
export LDFLAGS="-buildid="
step make -C "$work/src" -j"${JOBS:-8}" build TAGS="$FORGE_TAGS" EXECUTABLE=forgejo.exe \
    EXTRA_GOFLAGS="-trimpath -buildvcs=false"
step install -m 755 "$work/src/forgejo.exe" "$out/forgejo-$target.exe"
# lld's stamps hash the go linker's random temporary folder: set them from the code alone.
step python3 -I "$here/pe_normalize.py" "$out/forgejo-$target.exe" "$SOURCE_DATE_EPOCH"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ sha256sum forgejo-$target.exe > $out/forgejo-$target.exe.sha256"
else
    (cd "$out" && sha256sum "forgejo-$target.exe" > "forgejo-$target.exe.sha256" && cat "forgejo-$target.exe.sha256")
fi
