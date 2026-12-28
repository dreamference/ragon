#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared tools=pytest,python3.11
# covers: The five window pages show their pictures, a page that leaves the navigation is noticed, and the capture login stays with its own server.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 898 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts desktop docs dreamference ide ragon-rs/web scripts tests mkdocs.yml pyproject.toml
cd "$fixture/source"
suite=tests/test_docs_pages_not_thin.py
# The second suite: the capture fixture hands out its login only for a server it started itself.
run_pytest 50 "$suite" tests/test_docs_pictures_node.py

# The control: with one page's line gone from the navigation, the check is red and names the page.
line='          - Ask: apps/ask.md'
line=${line#????}
grep -Fq -- "$line" mkdocs.yml
grep -Fv -- "$line" mkdocs.yml > mkdocs.without
mv mkdocs.without mkdocs.yml
if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/control" \
    "$suite::test_every_page_on_disk_is_in_the_navigation" > "$RUN_EVIDENCE/control.log" 2>&1; then
    printf 'The navigation check passed without apps/ask.md\n' >&2
    exit 1
fi
grep -Fq "['apps/ask.md']" "$RUN_EVIDENCE/control.log"
finish_run
