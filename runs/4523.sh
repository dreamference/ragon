#!/usr/bin/env bash
# est_minutes=3
# needs=none
# `server stop` reports a container that docker refused to stop: the model server (#4026) and the
# diffusion sidecar. It does not prove the Mac install, uninstall and --launchd gaps of the package
# #4523 (#3246, #3251, #3279), so a PASS does not close that package.
# The tests stand in for docker; PYTHON names the interpreter.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=PASS
"${PYTHON:-python3}" -m pytest -q -p no:cacheprovider tests/test_server_stop_refusal.py || result=FAIL
printf 'RUN-RESULT issue=4523 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
[ "$result" = PASS ]
