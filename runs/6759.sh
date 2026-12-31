#!/usr/bin/env bash
# Tracker #6759: exercise both CTest class readers against fixture inventories.
# est_minutes=1 needs=none platform=linux,mac scope=shared kit=none tools=python3
# Set RUN_ENGINE_REPO to the engine checkout if it is outside the product tree.
set -euo pipefail

product=$(cd "$(dirname "$0")/.." && pwd)
engine=${RUN_ENGINE_REPO:-"$product/ragon-engine"}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-$(git -C "$product" rev-parse HEAD)}
trap 'status=$?; result=FAIL; if (( status == 0 )); then result=PASS; fi
printf "RUN-RESULT issue=6759 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
exit "$(( status != 0 ))"' EXIT

export PYTHONDONTWRITEBYTECODE=1
status=0
python3 "$engine/tests/test_check_ctest_classes.py" -v || status=1
python3 "$product/tests/test_engine_ctest_proxygen.py" -v || status=1
exit "$status"
