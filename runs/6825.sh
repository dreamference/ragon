#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -u
cd "${RUN_REPO:-$(dirname "$0")/..}" || exit 1
python="${RUN_PYTHON:-.venv/bin/python}"
if [[ $python == .venv/bin/python && ! -x $python ]]; then
    python=python3
fi
platform="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
[[ $platform != darwin ]] || platform=mac
head="${RUN_HEAD:-$(git rev-parse HEAD)}"
result=FAIL
if fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6825.XXXXXX"); then
    trap 'rm -rf -- "$fixture"' EXIT
    "$python" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
        tests/test_swe_bench_multilingual.py::test_the_agent_check_gives_git_the_ownership_answer_a_run_gives && result=PASS
fi
printf 'RUN-RESULT issue=6825 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
