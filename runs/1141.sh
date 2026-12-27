#!/usr/bin/env bash
# est_minutes=15
# Unattended 0.9.12 phone-page proof for tracker #1141 and merged #1221.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="$(uname -s)-$(uname -m)"
result=FAIL
temp=$(mktemp -d "$PWD/.phone-1141.XXXXXXXX")
finish() {
    rm -rf -- "$temp"
    printf 'RUN-RESULT issue=1141 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT

mode=${1:-direct}
py_action=${2:-python}
if [[ $mode != direct && $mode != --run-job ]] || [[ $py_action != python && $py_action != python-second ]]; then
    echo "Usage: runs/1141.sh [--run-job [python|python-second]]" >&2
    exit 2
fi

if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    if [[ $mode == --run-job ]]; then
        job=$(basename "$(pwd -P)")
        built="$HOME/work/build/jobs/$job/home/.local/share/dreamference/ragon/bin/ragon"
        if [[ ! -x $built ]]; then
            ../../run-job build
        fi
        test -x "$built"
        export RAGON_E2E_RAGON="$built"
    elif command -v ragon >/dev/null 2>&1; then
        export RAGON_E2E_RAGON="$(command -v ragon)"
    else
        build_home="$temp/build-home"
        mkdir -p "$build_home/.local/bin"
        HOME="$build_home" ragon-admin codex build --no-audit
        export RAGON_E2E_RAGON="$build_home/.local/share/dreamference/ragon/bin/ragon"
    fi
fi
test -x "$RAGON_E2E_RAGON"

if [[ $mode == --run-job ]] && [[ -f "$HOME/work/build/run-job.conf" ]]; then
    node_bin=$(
        base="$HOME/work/build"
        # shellcheck disable=SC1091
        . "$base/run-job.conf"
        printf '%s' "${NODE_BIN:-}"
    )
    if [[ -n $node_bin && -d $node_bin ]]; then
        export PATH="$node_bin:$PATH"
    fi
fi
if [[ -d "$HOME/work/node-dl" ]]; then
    for nd in "$HOME"/work/node-dl/node-v*/bin; do
        [[ -d $nd ]] && export PATH="$nd:$PATH"
    done
fi

pw_root="$temp"
if [[ $mode == --run-job ]]; then
    pw_root="$HOME/work/build/jobs/$(basename "$(pwd -P)")"
    mkdir -p "$pw_root"
fi

if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    if [[ ! -d "$pw_root/pw/node_modules/playwright" ]]; then
        mkdir -p "$pw_root/pw"
        npm install --prefix "$pw_root/pw" --no-save --no-audit --no-fund --silent playwright@1.63.0
    fi
    export RAGON_E2E_PLAYWRIGHT_DIR="$pw_root/pw"
fi

if [[ -z ${PLAYWRIGHT_BROWSERS_PATH:-} ]]; then
    if [[ -d "$pw_root/ms-playwright" ]]; then
        export PLAYWRIGHT_BROWSERS_PATH="$pw_root/ms-playwright"
    elif [[ -d "$HOME/.cache/ms-playwright" ]]; then
        export PLAYWRIGHT_BROWSERS_PATH="$HOME/.cache/ms-playwright"
    fi
fi
if ! NODE_PATH="$RAGON_E2E_PLAYWRIGHT_DIR/node_modules" node -e '
const fs = require("fs");
const { chromium } = require("playwright");
process.exit(fs.existsSync(chromium.executablePath()) ? 0 : 1);
' 2>/dev/null; then
    export PLAYWRIGHT_BROWSERS_PATH="$pw_root/ms-playwright"
    NODE_PATH="$RAGON_E2E_PLAYWRIGHT_DIR/node_modules" \
        "$RAGON_E2E_PLAYWRIGHT_DIR/node_modules/.bin/playwright" install chromium
fi

export RAGON_E2E_REQUIRE=1
node ragon-rs/web/tests/phone_page.mjs ragon-rs/web/static/phone.js

targets=(
    tests/test_as_team.py
    tests/test_phone_page_browser.py::test_an_approval_left_open_is_answered_once_after_the_phone_comes_back
    tests/test_phone_page_browser.py::test_a_stale_answer_does_not_settle_a_newer_request
    tests/test_phone_page_browser.py::test_the_page_is_off_until_it_is_switched_on_and_off_again_after
    tests/test_phone_page_browser.py::test_the_cloud_form_starts_a_task_of_the_signed_in_account_at_the_primary
    tests/test_phone_page_1141_browser.py
)

if [[ $mode == --run-job ]]; then
    if [[ $# -lt 2 ]] && compgen -G "$HOME/work/build/locks/step.py.*" >/dev/null \
        && ! compgen -G "$HOME/work/build/locks/step.1.*" >/dev/null; then
        py_action=python-second
    fi
    ../../run-job "$py_action" 0 "${targets[@]}" 2>&1 | tee "$temp/pytest.log"
else
    python=.venv/bin/python
    if [[ ! -x $python ]]; then python=python3; fi
    "$python" -m pytest -q -rfEs "${targets[@]}" 2>&1 | tee "$temp/pytest.log"
fi

grep -Eq '[1-9][0-9]* passed' "$temp/pytest.log"
if grep -Eq '[0-9]+ (failed|error|errors|skipped|xfailed|xpassed)' "$temp/pytest.log"; then
    exit 1
fi
result=PASS
