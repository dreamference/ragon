#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
trap 'printf "RUN-RESULT issue=5088 result=%s platform=linux head=%s needs=none\n" "$result" "$head"' EXIT
cd "$root"
python3 -m pytest -q tests/test_promotion_checksums.py tests/test_release_promotion.py
result=PASS
