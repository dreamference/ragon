#!/usr/bin/env bash
# Post-build check on Linux: the built ragon never reads ~/.codex/auth.json and sends no usage
# analytics (tracker a-airgap-05). Usage: post_build_no_codex_signin.sh <built ragon binary>
# Needs strace and rustc. Fails (never skips) when the binary or strace is missing.
set -euo pipefail
bin=${1:?Usage: post_build_no_codex_signin.sh BUILT-RAGON}
[[ -f "$bin" && -x "$bin" ]] || { echo "not an executable file: $bin" >&2; exit 2; }
command -v strace >/dev/null || { echo "strace is required" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
rustc --edition 2021 -O --test "$root/ragon-rs/tests/no_codex_signin.rs" -o "$tmp/no_codex_signin"
RAGON_BIN=$(realpath "$bin") RAGON_REQUIRE_BUILT=1 "$tmp/no_codex_signin"
