#!/usr/bin/env bash
# Post-build check on Linux: a sandboxed command at `/airgapped on` cannot connect() to user-reachable
# host control sockets, while at `/airgapped off` it can (tracker #107, a-airgap-03).
# Usage: post_build_sandbox_host_sockets.sh <built ragon binary>
# Fails (never skips) when the binary, bubblewrap or unprivileged user namespaces are unavailable.
set -euo pipefail
bin=${1:?Usage: post_build_sandbox_host_sockets.sh BUILT-RAGON}
[[ -f "$bin" && -x "$bin" ]] || { echo "not an executable file: $bin" >&2; exit 2; }
command -v bwrap >/dev/null || { echo "bwrap is required" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
if [[ -n "${PYTHON:-}" ]]; then
  py=$PYTHON
elif [[ -x "$root/.venv/bin/python" ]]; then
  py="$root/.venv/bin/python"
else
  py=python3
fi
RAGON_BIN=$(realpath "$bin") RAGON_REQUIRE_BUILT=1 "$py" -m pytest -q -rs "$root/tests/test_sandbox_host_sockets.py"
