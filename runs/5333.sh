#!/usr/bin/env bash
# Run script of #5333: the forge build clones again when the server cuts the connection.
# est_minutes=1 needs=none platform=linux kit=none scope=shared
# The build script runs with stand-ins for git, curl and tar; no network, no build.
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
head=$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)
result=FAIL code=1
if (cd "$repo" && "${PYTHON:-python3}" -m pytest -q tests/test_forge_native.py); then
  result=PASS code=0
fi
echo "RUN-RESULT issue=5333 result=$result platform=linux head=$head needs=none"
exit "$code"
