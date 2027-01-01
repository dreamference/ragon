#!/usr/bin/env bash
# est_minutes=6 needs=none
# BROWSER_E2E_TEST names the browser_e2e harness built from this checkout.
# RAGON_BROWSER_E2E_RAGON and RAGON_BROWSER_E2E_MODULES name the built package and Playwright.
# RAGON_BROWSER_E2E_PYTHON (default python3) has the test suite's packages: first the release check must
# require the real-engine proof below, bound to its own candidate.
# --attribution runs the candidate attribution regressions without an installed fixture.
# --candidate needs a resident loopback engine (RAGON_ASK_ENGINE_PORT), the built RAGON_E2E_RAGON,
# RAGON_CANDIDATE_VERSION, RAGON_E2E_PLAYWRIGHT_DIR and the disposable Admin fixture's RAGON_ASK_CONF_ARGS.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
[[ "$platform" != darwin ]] || platform=mac
needs=none
result=FAIL
python=${RAGON_BROWSER_E2E_PYTHON:-python3}
receipt=$(mktemp) || exit 1
trap 'rm -f -- "$receipt"' EXIT
proof=(
    tests/test_release_check_suites.py::test_the_release_requires_the_real_engine_web_proof_of_its_own_candidate
    tests/test_ask_conformance_run.py::test_candidate_gate_refuses_a_second_unmonitored_origin
    tests/test_ask_conformance_run.py::test_candidate_gate_checks_the_socket_that_served_the_journey
    tests/test_ask_conformance_run.py::test_candidate_gate_refuses_a_listener_the_live_candidate_does_not_hold
)
if [[ ${1:-} != --attribution ]]; then
    proof+=(tests/test_web_ask_browser_gated.py::test_the_admin_receipt_counts_only_when_the_candidate_served_the_node)
fi
if [[ ${1:-} == --candidate ]]; then
    needs=model
    if "$python" scripts/release_check_suites.py --only web-candidate; then
        result=PASS
    fi
elif ! "$python" -m pytest -q -p no:cacheprovider --junitxml="$receipt" "${proof[@]}" \
    || ! "$python" -c 'import sys, xml.etree.ElementTree as ET; sys.exit(bool(ET.parse(sys.argv[1]).findall(".//skipped")))' "$receipt"; then
    echo "The browser candidate proof failed or skipped a required case." >&2
elif [[ ${1:-} == --attribution ]]; then
    result=PASS
elif [[ -x ${BROWSER_E2E_TEST:-} && -x ${RAGON_BROWSER_E2E_RAGON:-} ]]; then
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
