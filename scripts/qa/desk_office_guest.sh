#!/usr/bin/env bash
# `ragon desk check`'s three office cases (DOCX, XLSX, PPTX) on a Linux guest with a working
# LibreOffice, for a desktop whose own cannot start (docs/dev/testing.md). Fed on standard input by
# scripts/qa/run_desktop_qa.py. The guest needs python3 with venv, git, soffice and an installed
# `ragon-docs`. Prints one `QA-RESULT` line, pass only when all three cases passed: a release-gate
# run, so a missing tool fails there instead of skipping.
set -uo pipefail

REPO_URL="https://github.com/dreamference/ragon"
NAME="Desk check: office files on the guest"
CACHE="$HOME/.cache/ragon-qa"
STARTED=$(date +%s)

# finish STATUS DETAIL: the one result line, then out.
finish() {
    python3 -c 'import json, sys; print("QA-RESULT " + json.dumps({"name": sys.argv[1], "status": sys.argv[2], "detail": sys.argv[3][-600:], "seconds": int(sys.argv[4])}))' \
        "$NAME" "$1" "$2" "$(($(date +%s) - STARTED))"
    [[ "$1" == pass ]]
    exit
}

# Everything the run writes, pip's cache included, goes into one folder of its own, removed on exit.
mkdir -p "$CACHE" && WORK="$(mktemp -d "$CACHE/office.XXXXXX")" || finish fail "no work folder on the guest"
trap 'rm -rf "$WORK"' EXIT
export PIP_CACHE_DIR="$WORK/pip" PIP_DISABLE_PIP_VERSION_CHECK=1

[[ ${QA_SOURCE_HEAD:-} =~ ^[0-9a-f]{40}$ ]] || finish fail "missing or invalid desktop source commit"
src="$WORK/src"
git init -q "$src" &&
    git -C "$src" fetch -q --depth 1 "$REPO_URL" "$QA_SOURCE_HEAD" &&
    git -C "$src" checkout -q --detach FETCH_HEAD ||
    finish fail "could not check out desktop source commit $QA_SOURCE_HEAD"
[[ $(git -C "$src" rev-parse HEAD) == "$QA_SOURCE_HEAD" ]] ||
    finish fail "guest checkout differs from desktop source commit $QA_SOURCE_HEAD"
python3 -m venv "$WORK/venv" || finish fail "no virtualenv on the guest"
py="$WORK/venv/bin/python"
# The desk bundle's own package versions, without the Python package and its PyTorch: these cases
# run the shipped desk tool and import nothing of it.
pins="$src/ragon-rs/desk-env/pins/python-$(uname -m)-unknown-linux-gnu.txt"
mapfile -t packages < <(sed -nE 's/^([A-Za-z0-9_.-]+==[^ ]+).*/\1/p' "$pins" 2>/dev/null)
[[ ${#packages[@]} -gt 0 ]] || finish fail "desktop source commit has no desk package pins for $(uname -m)"
out="$(timeout 900 "$py" -m pip install -q pytest "${packages[@]}" 2>&1)" \
    || finish fail "pip install failed: $(tail -3 <<< "$out")"

test="tests/test_desk_check_real_tools.py::test_desk_check_opens_a_reference_output_with_the_real_tools"
cd "$src" || finish fail "no checkout"
# No conftest and no project configuration: both belong to the whole suite and import the package.
out="$(RAGON_RELEASE_GATE=1 timeout 900 "$py" -m pytest --noconftest -c /dev/null --rootdir . \
    -q -rfE -p no:cacheprovider --basetemp "$WORK/tmp" \
    "$test[lease_renewal_letter.docx]" "$test[sales_totals.xlsx]" "$test[ops_meeting.pptx]" 2>&1)"
code=$?
echo "$out" | tail -40
summary="$(tail -1 <<< "$out")"
if [[ $code -eq 0 && "$summary" == "3 passed"* && "$summary" != *skipped* ]]; then
    finish pass "$summary"
fi
finish fail "exit $code: $(grep -E '^(FAILED|ERROR) ' <<< "$out" | head -3 | tr '\n' ' ') $summary"
