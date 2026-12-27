# Shared fixture and receipt handling for the Bash run scripts.
start_run() {
    issue=$1
    receipt=$2
    run_done=0
    fixture=
    trap 'end_run "$?"' EXIT
    trap 'exit 1' TERM HUP INT
    if [[ -z ${RUN_REPO:-} || -z ${RUN_PLATFORM:-} || -z ${RUN_EVIDENCE:-} ||
          ${RUN_ISSUE:-} != "$issue" || ! ${RUN_HEAD:-} =~ ^[0-9a-f]{40}$ ]]; then
        printf '%s\n' 'Invalid run environment' >&2
        return 1
    fi
    mkdir -p "$RUN_EVIDENCE" || return 1
    RUN_EVIDENCE=$(cd "$RUN_EVIDENCE" && pwd -P) || return 1
    fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-$issue.XXXXXX") || return 1
    local absolute_fixture
    absolute_fixture=$(cd "$fixture" && pwd -P) || return 1
    fixture=$absolute_fixture
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    export PATH="$PATH:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.nvm/versions/node/v24.19.0/bin"
}

end_run() {
    local rc=$1 result=FAIL
    trap - EXIT
    if declare -F cleanup_run >/dev/null; then
        cleanup_run || rc=1
    fi
    if [[ -n ${fixture:-} ]]; then
        rm -rf -- "$fixture" || rc=1
    fi
    if [[ $rc == 0 && $run_done == 1 ]]; then
        result=PASS
    else
        rc=1
    fi
    printf "$receipt\n" "$issue" "$result" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"
    exit "$rc"
}

finish_run() {
    run_done=1
}

expect_vitest_passes() {
    node - "$@" <<'JS'
const [log, expected, pattern] = process.argv.slice(2);
const result = require(log);
const tests = result.testResults.flatMap(file => file.assertionResults);
const match = pattern === undefined ? null : new RegExp(pattern);
const selected = tests.filter(test => !match || match.test(test.fullName));
const passed = Number(expected);
const pending = tests.length - selected.length;
if (result.success !== true || selected.length !== passed ||
    selected.some(test => test.status !== "passed") ||
    result.numPassedTests !== passed || result.numFailedTests !== 0 ||
    result.numPendingTests !== pending || result.numTodoTests !== 0 ||
    result.numTotalTests !== passed + pending) {
  throw new Error(`Expected ${passed} passes and no skipped selections in ${log}`);
}
JS
}

expect_cargo_pass() {
    local log=$1 name=$2
    grep -Fxq "test $name ... ok" "$log" || return 1
    grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' "$log"
}

expect_playwright_passes() {
    local log=$1 expected=$2
    if awk -v expected="$expected" '
        $1 ~ /^[0-9]+$/ && $2 == "passed" {
            summaries++
            passed = $1
        }
        $1 ~ /^[1-9][0-9]*$/ && $2 ~ /^(skipped|failed|flaky|interrupted|did)$/ {
            incomplete = 1
        }
        END { exit !(summaries == 1 && passed == expected && !incomplete) }
    ' "$log"; then
        return 0
    fi
    printf 'Expected exactly %s Playwright passes in %s\n' "$expected" "$log" >&2
    return 1
}

copy_source() {
    mkdir -p "$fixture/source" || return 1
    (cd "$RUN_REPO" && tar --exclude=node_modules --exclude=target -cf - "$@") |
        tar -xf - -C "$fixture/source" || return 1
    chmod -R u+rwX "$fixture/source"
}

install_js() {
    npm ci --ignore-scripts --no-audit --no-fund
}

require_mac_session() {
    [[ $RUN_PLATFORM == mac && $(uname -s) == Darwin && $(uname -m) == arm64 ]] || return 1
    launchctl print "gui/$(id -u)" > /dev/null
}

require_kit() {
    if [[ -z ${RUN_KIT:-} ]]; then
        printf '%s\n' 'RUN_KIT is required' >&2
        return 1
    fi
    RUN_KIT=$(cd "$RUN_KIT" && pwd -P) || return 1
    python3 - "$RUN_KIT/manifest.json" "$RUN_HEAD" "$RUN_PLATFORM" <<'PYTHON'
import json
import sys
from pathlib import Path

manifest_path, head, platform = sys.argv[1:]
manifest = json.loads(Path(manifest_path).read_text(encoding="utf-8"))
if (manifest.get("head"), manifest.get("platform")) != (head, platform):
    sys.exit("RUN_KIT manifest does not match RUN_HEAD and RUN_PLATFORM")
PYTHON
}

mac_app() {
    local app
    for app in "$RUN_KIT/Ragon.app" "$RUN_KIT/Applications/Ragon.app" "$RUN_KIT"; do
        if [[ -x $app/Contents/MacOS/Ragon ]]; then
            printf '%s\n' "$app/Contents/MacOS/Ragon"
            return
        fi
    done
    printf 'No Ragon.app in RUN_KIT\n' >&2
    return 1
}
