#!/usr/bin/env bash
# est_minutes=2 needs=none scope=shared tools=python
set -eu
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
result=FAIL
trap 'printf "RUN-RESULT issue=6496 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [ "$result" = PASS ] || exit 1' EXIT
"${RAGON_TEST_PYTHON:-${RUN_PYTHON:-python3}}" -m pytest -q -p no:cacheprovider tests/test_admin_picks.py
result=PASS
