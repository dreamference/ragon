#!/usr/bin/env bash
# Post-build check on Linux: at `/airgapped on`, a sandboxed command in `ragon exec` cannot
# connect over TCP to a loopback listener outside the sandbox (works at `off`), and dropping
# bubblewrap `--unshare-net` is caught (tracker #106, a-airgap-02).
# Usage: post_build_airgapped_sandbox_network.sh <built ragon binary>
# Fails (never skips) when the binary, rustc, bubblewrap or unprivileged user/net namespaces are missing.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
bin=${1:?Usage: post_build_airgapped_sandbox_network.sh BUILT-RAGON}
[[ -f "$bin" && -x "$bin" ]] || { echo "not an executable file: $bin" >&2; exit 2; }
command -v bwrap >/dev/null || { echo "bwrap is required" >&2; exit 2; }
command -v rustc >/dev/null || { echo "rustc is required" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
rustc --edition 2021 -O --test "$root/ragon-rs/tests/airgapped_sandbox_network.rs" -o "$tmp/airgapped_sandbox_network"
RAGON_BIN=$(realpath "$bin") RAGON_REQUIRE_BUILT=1 "$tmp/airgapped_sandbox_network" --test-threads=1
