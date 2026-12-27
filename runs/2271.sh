#!/usr/bin/env bash
# est_minutes=2
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
if "${PYTHON:-python3}" -m pytest -q \
    tests/test_site_companies.py::test_each_page_shows_the_address_as_link_and_text \
    tests/test_site_companies.py::test_the_footer_links_the_company_papers_index \
    tests/test_site_next_close.py::test_footer_columns_are_product_docs_project_legal \
    tests/test_site_next_build.py::test_size_budget_shipped_page_is_under_the_budget; then
    result=PASS
fi
echo "RUN-RESULT issue=2271 result=$result platform=$platform head=$head needs=none"
[[ $result == PASS ]]
