#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
# The program starts a copy of this script in an empty folder; RUN_REPO is the source, an exported tree that cannot be written.
set -euo pipefail
root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
result=FAIL
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"; printf "RUN-RESULT issue=5088 result=%s platform=linux head=%s needs=none\n" "$result" "$head"' EXIT
cd "$root"
PYTHONDONTWRITEBYTECODE=1 "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_promotion_checksums.py tests/test_release_promotion.py
result=PASS
