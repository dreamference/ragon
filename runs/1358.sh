#!/usr/bin/env bash
# #1358: run the eight packaged desktop regressions on an unlocked arm64 Mac.
# est_minutes=15
set -euo pipefail
native_check() {
    local head=$1
    shift
    if [[ ${1:-} == --dry-run ]]; then
        shift
        if [[ $# -gt 0 ]]; then
            local repo=$1 path
            shift
            for path in "$@"; do test -e "$repo/$path" || return 1; done
        fi
        printf 'Expected head %s\n' "$head"
        return 0
    fi
    : "${RAGON_NATIVE_BOOKING:?Check coord-fill locked BOX from the coordinator and record the slot first}"
    : "${REPO:?Set REPO to a disposable, exact-head checkout}"
    if [[ -n ${RAGON_NATIVE_ARCHIVE_HEAD:-} ]]; then
        test "$RAGON_NATIVE_ARCHIVE_HEAD" = "$head"
    else
        test "$(git -C "$REPO" rev-parse HEAD)" = "$head"
        test -z "$(git -C "$REPO" status --porcelain --untracked-files=no)"
    fi
    cd "$REPO"
}


candidate=3c170d1618cba6432506aa25a4936b077d6a3c7d
head=${RAGON_1358_HEAD:-$candidate}
e2e=desktop/electron/e2e
specs=(real-app-steer-access.e2e.ts real-app-restart.e2e.ts real-app-remote-sessions.e2e.ts)
counts=(3 2 3)
refusal='Ask for approval: a command writes in the project folder and not outside it'

check_source() {
    local source=$1 spec
    local actual=${RAGON_NATIVE_ARCHIVE_HEAD:-}
    if [[ -z $actual ]]; then actual=$(git -C "$source" rev-parse HEAD); fi
    [[ $head =~ ^[0-9a-f]{40}$ && $actual == "$head" ]]
    native_check "$head" --dry-run "$source" "$e2e/playwright.config.ts" "$e2e/real-app-session.ts"
    for spec in "${specs[@]}"; do test -f "$source/$e2e/$spec"; done
    grep -Fq 'spawn(packagedRagon()' "$source/$e2e/real-app-restart.e2e.ts"
    grep -Fq 'const ragon = packagedRagon();' "$source/$e2e/real-app-session.ts"
    grep -Fq "test(\"$refusal\"" "$source/$e2e/${specs[0]}"
    grep -Fq "toBe(reaches)" "$source/$e2e/${specs[0]}"
    grep -Fq 'status [1-9]' "$source/$e2e/${specs[0]}"
    grep -Fq 'operation not permitted' "$source/$e2e/${specs[0]}"
}

if [[ ${1:-} == --dry-run && $# == 2 ]]; then
    check_source "$2"
    printf 'Packaged macOS plan: %s (%s cases each, in order)\n' "${specs[*]}" "${counts[*]}"
    exit
elif [[ $# != 0 ]]; then
    printf 'Usage: %s [--dry-run SOURCE]\n' "$0" >&2
    exit 2
fi

receipt() {
    local status=$? result=FAIL
    trap - EXIT
    if (( status == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=1358 result=%s platform=macos-arm64 head=%s needs=none\n' "$result" "$head"
    if (( status != 0 )); then exit 1; fi
}
trap receipt EXIT
umask 077
native_check "$head"
check_source "$PWD"
[[ $(uname -sm) == 'Darwin arm64' ]]
test "$(stat -f %u /dev/console)" = "$(id -u)"
launchctl print "gui/$(id -u)" >/dev/null

: "${RAGON_GATE_APP:?Set the absolute path to the packaged executable}"
: "${RAGON_GATE_APP_HEAD:?Set the source SHA from the package build receipt}"
: "${RAGON_E2E_ACCOUNTS_PYTHON:?Set the absolute path to Python with this checkout installed}"
: "${EVIDENCE:?Set a new absolute evidence directory outside the disposable checkout}"
[[ $RAGON_GATE_APP == /*.app/Contents/MacOS/Ragon && -x $RAGON_GATE_APP && $RAGON_GATE_APP_HEAD == "$head" ]]
[[ $RAGON_E2E_ACCOUNTS_PYTHON == /* && -x $RAGON_E2E_ACCOUNTS_PYTHON && $EVIDENCE == /* ]]
contents=$(dirname "$(dirname "$RAGON_GATE_APP")")
resources=$contents/Resources
test -x "$resources/ragon"
test -f "$resources/app.asar"
test -x desktop/electron/node_modules/.bin/playwright
codesign --verify --deep --strict -R='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "${contents%/Contents}"
mkdir -m 700 "$EVIDENCE"
mkdir -m 700 "$EVIDENCE/home" "$EVIDENCE/tmp" "$EVIDENCE/child-tmp"
export HOME="$EVIDENCE/home" TMPDIR="$EVIDENCE/tmp/" RAGON_E2E_CHILD_TMPDIR="$EVIDENCE/child-tmp"
"$RAGON_E2E_ACCOUNTS_PYTHON" -c 'import dreamference.accounts, dreamference.node.node_identity, dreamference.vllm_server.model_gate_service'
printf 'head=%s\nbooking=%s\nplatform=%s\n' "$head" "$RAGON_NATIVE_BOOKING" "$(uname -sm)" > "$EVIDENCE/receipt"
sw_vers > "$EVIDENCE/macos"
(cd "$contents"; shasum -a 256 MacOS/Ragon Resources/ragon Resources/app.asar) > "$EVIDENCE/package.sha256"

cd desktop/electron
export RAGON_GATE_APP RAGON_E2E_ACCOUNTS_PYTHON RAGON_REAL_E2E=1
result=0
for index in "${!specs[@]}"; do
    spec=${specs[index]}
    expected_refusal=
    if [[ $index == 0 ]]; then expected_refusal=$refusal; fi
    status=0
    ./node_modules/.bin/playwright test -c e2e/playwright.config.ts "$spec" --workers=1 --retries=0 --reporter=json --trace off \
        --output="$EVIDENCE/$spec.artifacts" > "$EVIDENCE/$spec.json" 2> "$EVIDENCE/$spec.stderr" || status=$?
    printf '%s exit=%s\n' "$spec" "$status" | tee -a "$EVIDENCE/receipt"
    if ! node - "$EVIDENCE/$spec.json" "${counts[index]}" "$expected_refusal" <<'JS' | tee -a "$EVIDENCE/receipt"; then
const [file, count, refusal] = process.argv.slice(2);
const report = JSON.parse(require("node:fs").readFileSync(file, "utf8"));
const { expected: passed, unexpected: failed, skipped, flaky, duration } = report.stats;
console.log(`passed=${passed} failed=${failed} skipped=${skipped} flaky=${flaky} duration_ms=${duration}`);
const specList = (suite) => [...(suite.specs ?? []), ...(suite.suites ?? []).flatMap(specList)];
const specs = report.suites.flatMap(specList);
if (passed !== Number(count) || failed || skipped || flaky || specs.length !== Number(count)) {
    process.exitCode = 1;
}
if (refusal) {
    const proved = specs.some(({title, tests}) =>
        title === refusal && tests.length === 1 && tests[0].results.length === 1 &&
        tests[0].results[0].status === "passed");
    console.log(`write_refused=${proved}`);
    if (!proved) process.exitCode = 1;
}
JS
        result=1
    fi
    if (( status != 0 )); then result=1; fi
done
exit "$result"
