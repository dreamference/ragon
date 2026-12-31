#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# A fleet file carries the company sign-in key with the accounts, and a file without it says that
# company sign-in must be set up again (tracker #6706). It works in a home of its own.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
rc=1
work=$(mktemp -d) || exit 1
trap 'rm -rf -- "$work"' EXIT
python=.venv/bin/python
if [[ ! -x "$python" ]]; then python=python3; fi
if ! "$python" -c 'import dreamference, pytest' 2>/dev/null; then
    python3 -m venv "$work/venv" &&
        "$work/venv/bin/pip" install --quiet -e '.[dev,sdk]' pytest
    python="$work/venv/bin/python"
fi
if "$python" -m pytest -q -p no:cacheprovider tests/test_admin_x14_4.py -k 'fleet'; then
    result=PASS
    rc=0
fi
printf 'RUN-RESULT issue=6706 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$head"
exit "$rc"
