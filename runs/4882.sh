#!/usr/bin/env bash
# Tracker #4882 (and #4883): every documented run of a downloaded .ps1 script in docs/ and
# README.md passes `powershell -ExecutionPolicy Bypass -File`, `will-it-run.md` has no raw `<p>`
# backticks, and the 0.9.9.2 bridge-key recovery section on `installation.md` points Linux nodes
# to the release installer rather than `ragon update`.
# est_minutes=1
# needs=none
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-$root/.venv/bin/python}
[ -x "$python" ] || python=python3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home"
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)}

result=FAIL
if env -u DREAMFERENCE_VLLM_HOST HOME="$work/home" PYTHONDONTWRITEBYTECODE=1 \
    "$python" -m pytest -q -p no:cacheprovider \
    "$root/tests/test_docs_first_steps.py" \
    "$root/tests/test_docs_updating_page.py" \
    "$root/tests/test_docs_internal_links.py" </dev/null; then
    result=PASS
fi

echo "RUN-RESULT issue=4882 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
