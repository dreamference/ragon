#!/usr/bin/env bash
# est_minutes=5
# Issue 3979: a Spark reference hold ends by itself, keeps its answers and brings both model servers back before it frees the box.
# The kit's own programs run for real; ssh, docker and the advisor program are the tests' stand-ins, so no box is touched.
set -u
cd "$(dirname "$0")/.." || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD)
result=FAIL
trap 'echo "RUN-RESULT issue=3979 result=$result platform=$platform head=$head needs=none"' EXIT
[[ $platform == linux ]] || { echo "The Spark stand-ins need Linux." >&2; exit 1; }
python=python3
[[ -x .venv/bin/python ]] && python=.venv/bin/python
out=$(mktemp) || exit 1
"$python" -m pytest -q -rs -n 6 -p no:cacheprovider \
    tests/test_advisor_quality_spark.py tests/test_advisor_quality_recovery.py tests/test_rv4_probe.py 2>&1 | tee "$out"
rc=${PIPESTATUS[0]}
# The one skip allowed: a host that lets no user mount a small disk. The full disk is then shown by the test beside it.
if [[ $rc == 0 ]] && ! grep '^SKIPPED' "$out" | grep -qv 'lets no user mount a small file system'; then result=PASS; fi
rm -f "$out"
[[ $result == PASS ]]
