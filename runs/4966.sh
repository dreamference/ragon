#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux
# Work package #4966, site and docs facts: the privacy table, the conduct contact, the stated licence, the 0.9.10 notes, the
# committed pages and the phone menu at 390 px in every language.
#
#   runs/4966.sh        PYTHON: an interpreter with this checkout and its `dev` extra; CHROME: the browser to use
#
# A missing browser is a failure here, not a skip: the menu check has to run.
set -u
cd "$(dirname "$0")/.." || exit 1
head=${RUN_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}
result=FAIL
if RAGON_REQUIRE_CHROME=1 PYTHONDONTWRITEBYTECODE=1 "${PYTHON:-python3}" -m pytest -q -p no:cacheprovider \
    tests/test_docs_privacy_facts.py tests/test_docs_internal_links.py tests/test_website.py \
    tests/test_site_next_menus.py::test_phone_menu_does_not_scroll_sideways \
    tests/test_site_next_proof.py::test_every_stated_licence_is_the_one_of_the_package; then
  result=PASS
fi
echo "RUN-RESULT issue=4966 result=$result platform=linux head=$head needs=none"
[ "$result" = PASS ]
