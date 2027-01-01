#!/usr/bin/env bash
# est_minutes=6 needs=none
# BROWSER_E2E_TEST names the browser_e2e harness built from this checkout.
# RAGON_BROWSER_E2E_RAGON and RAGON_BROWSER_E2E_MODULES name the built package and Playwright.
# --candidate needs a resident loopback engine (RAGON_ASK_ENGINE_PORT), the built RAGON_E2E_RAGON,
# RAGON_CANDIDATE_VERSION, RAGON_E2E_PLAYWRIGHT_DIR and the disposable Admin fixture's RAGON_ASK_CONF_ARGS.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
[[ "$platform" != darwin ]] || platform=mac
needs=none
result=FAIL
if [[ ${1:-} == --candidate ]]; then
    needs=model
    if "${RAGON_BROWSER_E2E_PYTHON:-python3}" scripts/release_check_suites.py --only web-candidate; then
        result=PASS
    fi
elif [[ -x ${BROWSER_E2E_TEST:-} && -x ${RAGON_BROWSER_E2E_RAGON:-} ]]; then
    receipt=$(mktemp) || exit 1
    trap 'rm -f -- "$receipt"' EXIT
    if RAGON_BROWSER_E2E_ROOT="$PWD" RAGON_BROWSER_E2E_INSTALLED=1 \
        "$BROWSER_E2E_TEST" --ignored --exact --nocapture \
        browser_ask_chat_streams_stops_and_survives_reopen_on_an_installed_build | tee "$receipt" \
        && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$receipt"; then
        result=PASS
    fi
else
    echo "Set BROWSER_E2E_TEST and RAGON_BROWSER_E2E_RAGON to the executables from the release build." >&2
fi
printf 'RUN-RESULT issue=6895 result=%s platform=%s head=%s needs=%s\n' "$result" "$platform" "$head" "$needs"
[[ "$result" == PASS ]]
