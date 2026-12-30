#!/usr/bin/env bash
# Tracker #4883: the bridge-key recovery names the Linux node installer and a check for each messenger.
# A source check on Linux: it reads the pages and the code and runs no installer.
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4883 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# No .venv is needed: these tests want pytest and Markdown only, not the package and not conftest.py.
python=${PYTHON:-python3}
if ! "$python" -c 'import markdown, pytest' 2>/dev/null; then
    python3 -m venv "$fixture/venv" || exit 1
    "$fixture/venv/bin/pip" install -q pytest Markdown || exit 1
    python=$fixture/venv/bin/python
fi
mkdir "$fixture/home" || exit 1
cd "$RUN_REPO" || exit 1
env HOME="$fixture/home" PYTHONDONTWRITEBYTECODE=1 "$python" -m pytest -q -p no:cacheprovider --noconftest \
    tests/test_docs_updating_page.py \
    tests/test_docs_internal_links.py \
    </dev/null || exit 1
finish_run
