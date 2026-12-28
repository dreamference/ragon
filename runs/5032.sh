#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Website footer (#5032) and product-picture live-controls (#5052) checks.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case $(uname -s) in
        Darwin) export RUN_PLATFORM=mac ;;
        *) export RUN_PLATFORM=linux ;;
    esac
fi
export RUN_ISSUE=${RUN_ISSUE:-5032}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || printf 'unknown')}
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then
        rm -rf -- "$own_evidence"
    fi
}
source "$RUN_REPO/runs/common.bash"
start_run 5032 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
python=${PYTHON:-$RUN_REPO/.venv/bin/python}
if [[ -x $python ]] && "$python" -c 'import pytest' >/dev/null 2>&1; then
    export PATH="$(dirname "$python"):$PATH"
else
    prepare_run_python
fi
export RAGON_REQUIRE_CHROME=1
run_pytest 4 \
    tests/test_site_next_close.py::test_footer_columns_are_product_docs_project_legal \
    tests/test_site_next_close.py::test_footer_columns_have_plain_headings_and_links_across_pages \
    'tests/test_site_next_hero.py::test_product_picture_rules_and_live_controls[live-controls]' \
    tests/test_site_next_hero.py::test_live_controls_settle_page_assets_and_fail_on_control_requests
finish_run
