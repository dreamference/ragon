#!/usr/bin/env bash
# Builds NetBird's combined server (`netbird-server`: management, signal and private DNS in one
# process) natively for a node that cannot run its container: the Windows node first (0.9.11 bar
# row W7), the same command for Linux and macOS later (Q77/Q78). The version is the one the Linux
# primary runs from its image (dreamference/remote/remote_settings.py SERVER_IMAGE, spec
# DREAMFERENCE_RAGON_REMOTE_ACCESS.md §0.1): NetBird is used as it is, unpatched.
#
# The server links SQLite through cgo, so a cross-build needs a C compiler for the target; zig's
# `zig cc` is that compiler for every target from one host.
#
# Usage: GO=<go binary> ZIG=<zig binary> scripts/build_netbird_server.sh <goos> <goarch> <out dir>
#   e.g. scripts/build_netbird_server.sh windows amd64 out/
# Prints the built file's path and SHA-256 on the last line.
set -euo pipefail

NETBIRD_TAG="v0.80.0"
NETBIRD_COMMIT="fca64287cf51a85552a41b022013abbfdb335452"
GO_VERSION="go1.26.10"
ZIG_VERSION="0.15.1"

goos="${1:?goos (windows, linux, darwin)}"
goarch="${2:?goarch (amd64, arm64)}"
out="${3:?output folder}"
# Absolute paths: the build runs from inside the clone.
go_bin="$(command -v "${GO:-go}")" || { echo "no go: set GO" >&2; exit 2; }
zig_bin="$(command -v "${ZIG:-zig}")" || { echo "no zig: set ZIG" >&2; exit 2; }
go_bin="$(realpath "$go_bin")"
zig_bin="$(realpath "$zig_bin")"

case "$goos/$goarch" in
  windows/amd64) target="x86_64-windows-gnu"; suffix=".exe" ;;
  windows/arm64) target="aarch64-windows-gnu"; suffix=".exe" ;;
  linux/amd64) target="x86_64-linux-gnu.2.35"; suffix="" ;;
  linux/arm64) target="aarch64-linux-gnu.2.35"; suffix="" ;;
  darwin/arm64) target="aarch64-macos"; suffix="" ;;
  *) echo "unsupported target: $goos/$goarch" >&2; exit 2 ;;
esac

have_go="$("$go_bin" env GOVERSION)"
[ "$have_go" = "$GO_VERSION" ] || { echo "need $GO_VERSION, $go_bin is $have_go" >&2; exit 2; }
have_zig="$("$zig_bin" version)"
[ "$have_zig" = "$ZIG_VERSION" ] || { echo "need zig $ZIG_VERSION, $zig_bin is $have_zig" >&2; exit 2; }

mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$NETBIRD_TAG" \
  https://github.com/netbirdio/netbird.git "$work/netbird"
have_commit="$(git -C "$work/netbird" rev-parse HEAD)"
[ "$have_commit" = "$NETBIRD_COMMIT" ] || { echo "tag $NETBIRD_TAG is $have_commit, pinned $NETBIRD_COMMIT" >&2; exit 3; }

# zig needs `cc -target …` as one command; cgo takes CC as a program, so wrap it.
printf '#!/bin/sh\nexec "%s" cc -target %s "$@"\n' "$zig_bin" "$target" > "$work/cc"
printf '#!/bin/sh\nexec "%s" c++ -target %s "$@"\n' "$zig_bin" "$target" > "$work/cxx"
chmod +x "$work/cc" "$work/cxx"

binary="$out/netbird-server-$goos-$goarch$suffix"
(
  cd "$work/netbird/combined"
  GOTOOLCHAIN=local CGO_ENABLED=1 GOOS="$goos" GOARCH="$goarch" CC="$work/cc" CXX="$work/cxx" \
    "$go_bin" build -trimpath -buildvcs=false \
    -ldflags "-s -w -X github.com/netbirdio/netbird/version.version=${NETBIRD_TAG#v}" \
    -o "$binary" .
)
# macOS has shasum in place of sha256sum.
sha256_of() { if command -v sha256sum > /dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
digest="$(sha256_of "$binary")"
echo "$binary $digest"
