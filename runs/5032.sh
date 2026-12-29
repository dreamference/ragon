#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Website footer checks and shared entry point for the live-controls run.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case $(uname -s) in
        Darwin) export RUN_PLATFORM=mac ;;
        *) export RUN_PLATFORM=linux ;;
    esac
fi
issue=${1:-5032}
case $issue in
    5032|5052) ;;
    *) exit 1 ;;
esac
export RUN_ISSUE=${RUN_ISSUE:-$issue}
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
start_run "$issue" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if [[ -n ${PYTHON:-} ]]; then
    run_python=$(command -v "$PYTHON") || exit 1
    python3() { "$run_python" "$@"; }
else
    prepare_run_python
fi
export RAGON_REQUIRE_CHROME=1
case $issue in
    5032)
        run_pytest 2 \
            tests/test_site_next_close.py::test_footer_columns_are_product_docs_project_legal \
            tests/test_site_next_close.py::test_footer_columns_have_plain_headings_and_links_across_pages
        ;;
    5052)
        run_pytest 4 \
            'tests/test_site_next_hero.py::test_product_picture_rules_and_live_controls[live-controls]' \
            tests/test_site_next_hero.py::test_live_controls_settle_page_assets_and_fail_on_control_requests \
            tests/test_site_next_hero.py::test_live_controls_detect_page_requests_to_the_icon \
            tests/test_site_next_hero.py::test_live_controls_only_exempt_browser_icon_events
        ;;
esac
finish_run
