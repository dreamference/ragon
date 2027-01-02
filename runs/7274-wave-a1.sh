#!/usr/bin/env bash
# est_minutes=1
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
tmp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$tmp"' EXIT
if "${PYTHON:-python3}" -m pytest -q --basetemp "$tmp/pytest" \
    tests/test_release_build_order.py tests/test_release_check_steps.py \
    tests/test_plugin_mirror.py::test_one_429_then_200_passes_and_always_429_fails &&
    command -v zstd >/dev/null; then
    result=PASS
fi
printf 'RUN-RESULT issue=7274 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
