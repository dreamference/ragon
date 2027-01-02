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
    export PATH="$PATH:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.nvm/versions/node/v24.19.0/bin"
    check_run_tools "${BASH_SOURCE[1]}" || return 1
    mkdir -p "$RUN_EVIDENCE" || return 1
    RUN_EVIDENCE=$(cd "$RUN_EVIDENCE" && pwd -P) || return 1
    fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-$issue.XXXXXX") || return 1
    local absolute_fixture
    absolute_fixture=$(cd "$fixture" && pwd -P) || return 1
    fixture=$absolute_fixture
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    # A server started by an inherited sccache wrapper could outlive this temporary directory.
    case ${RUSTC_WRAPPER:-} in
        sccache|*/sccache|sccache.exe|*/sccache.exe) export RUSTC_WRAPPER= ;;
    esac
}

# Read only the leading comments of the entry script. Bash 3.2 has no mapfile.
check_run_tools() {
    local line field tool tools= missing= python_ready=0
    local -a fields names
    while IFS= read -r line || [[ -n $line ]]; do
        [[ $line =~ ^[[:space:]]*$ ]] && continue
        [[ $line =~ ^[[:space:]]*# ]] || break
        IFS=$' \t\r' read -r -a fields <<< "${line#*#}"
        for field in ${fields[@]+"${fields[@]}"}; do
            case "$field" in tools=*) tools=${field#tools=} ;; esac
        done
    done < "$1" || return 1
    [[ -n $tools ]] || return 0
    IFS=, read -r -a names <<< "$tools"
    # Select the interpreter before checking its imports, regardless of declaration order.
    if [[ ,$tools, == *,python3.11,* ]] && select_run_python >/dev/null 2>&1; then
        python_ready=1
    fi
    for tool in "${names[@]}"; do
        case "$tool" in
            python3.11) [[ $python_ready == 1 ]] || missing="$missing $tool" ;;
            pytest) "${RUN_PYTHON:-python3}" -c 'import pytest' >/dev/null 2>&1 || missing="$missing $tool" ;;
            *) command -v -- "$tool" >/dev/null 2>&1 || missing="$missing $tool" ;;
        esac
    done
    if [[ -n $missing ]]; then
        trap - EXIT
        printf 'TOOLS-MISSING%s\n' "$missing"
        exit 75
    fi
}

select_run_python() {
    local python=${RUN_PYTHON:-python3}
    local version='import sys; sys.exit(sys.version_info < (3, 11))'
    if ! "$python" -c "$version"; then
        [[ -z ${RUN_PYTHON:-} ]] || return 1
        python=/opt/homebrew/bin/python3
        "$python" -c "$version" || return 1
    fi
    # Keep a PATH command resolvable even if a proof changes its working directory.
    RUN_PYTHON=$(command -v -- "$python") || return 1
    export RUN_PYTHON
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
    if [[ $rc == 75 && ${run_blocked:-0} == 1 ]]; then
        exit 75
    fi
    if [[ $rc == 0 && $run_done == 1 ]]; then
        result=PASS
    else
        rc=1
    fi
    printf "$receipt\n" "$issue" "$result" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"
    exit "$rc"
}

# A missing prerequisite gets one line and no receipt. The EXIT handler still cleans up.
block_run() {
    run_blocked=1
    printf 'BLOCKED: %s\n' "$*"
    exit 75
}

require_throwaway_vm() {
    [[ ${RUN_DISPOSABLE_GUEST:-} == 1 ]] &&
        command -v systemd-detect-virt >/dev/null &&
        systemd-detect-virt --quiet --vm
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
    # Cargo can reuse a target from a different checkout with newer build timestamps.
    (cd "$RUN_REPO" && tar --exclude=node_modules --exclude=target -cf - "$@") |
        tar -xmf - -C "$fixture/source" || return 1
    chmod -R u+rwX "$fixture/source"
}

# export_codex: the patched codex workspace with the launcher crate in $fixture/src/codex-rs, and the pinned V8 in the
# environment. The checkout of a run has no codex source, so the release tag it names is fetched into a copy.
export_codex() {
    copy_source --exclude=./codex . || return 1
    local codex=$fixture/source/codex tag url
    tag=$(cd "$fixture/source" && python3 -c \
        'from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG as t; print(t)') || return 1
    url=$(git config -f "$fixture/source/.gitmodules" submodule.codex.url) || return 1
    git init -q "$codex" || return 1
    git -C "$codex" fetch -q --depth 1 "$url" "refs/tags/$tag" || return 1
    git -C "$codex" checkout -q --detach FETCH_HEAD || return 1
    (cd "$fixture/source" && HOME="$fixture" python3 - "$fixture" <<'PYTHON') || return 1
import shlex
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

fixture = Path(sys.argv[1])
if not CodexBrandedBuilder.prepare_source(str(fixture / "src")):
    sys.exit("Could not prepare the launcher workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(fixture / "src"))
if not v8:
    sys.exit("Could not verify the V8 build input")
settings = {**RELEASE_PROFILE_OVERRIDES, **v8}
(fixture / "codex.env").write_text("".join(f"export {k}={shlex.quote(v)}\n" for k, v in settings.items()))
PYTHON
    source "$fixture/codex.env"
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

require_linux() {
    [[ $RUN_PLATFORM == linux && $(uname -s) == Linux ]]
}

# A Docker without containers, first on the PATH, so that a test that looks for one of the machine's containers
# runs the same on every box. Its calls are kept in docker.log beside the evidence.
use_empty_docker() {
    mkdir -p "$fixture/bin" || return 1
    printf '%s\n' '#!/bin/sh' "printf '%s\\n' \"\$*\" >> '$RUN_EVIDENCE/docker.log'" \
        'case "$1" in ps|images) exit 0 ;; esac' 'echo "Error: No such object" >&2' 'exit 1' \
        > "$fixture/bin/docker" || return 1
    chmod +x "$fixture/bin/docker" || return 1
    export PATH="$fixture/bin:$PATH"
}

linux_launcher() {
    local launcher
    for launcher in "${RUN_KIT:?}/bin/ragon" "$RUN_KIT/ragon" \
        "$RUN_KIT/resources/ragon" "$RUN_KIT"/Ragon-linux-*/resources/ragon; do
        if [[ -f $launcher && -x $launcher ]]; then
            realpath "$launcher"
            return
        fi
    done
    printf 'No Linux ragon in RUN_KIT\n' >&2
    return 1
}

# Provision the test imports without installing the project or its model runtimes.
prepare_run_python() {
    select_run_python || { printf '%s\n' 'Python 3.11 or newer is required' >&2; return 1; }
    export PYTHONDONTWRITEBYTECODE=1 PIP_DISABLE_PIP_VERSION_CHECK=1
    "$RUN_PYTHON" -m venv "$fixture/venv" 2>&1 | tee "$RUN_EVIDENCE/python.log" || return 1
    export PATH="$fixture/venv/bin:$PATH"
    export RUN_PYTHON="$fixture/venv/bin/python3"
    python3 -m pip install --no-input --no-cache-dir \
        pytest requests pyyaml toml rich argon2-cffi cryptography numpy tzlocal "$@" \
        2>&1 | tee -a "$RUN_EVIDENCE/python.log"
}

run_pytest() {
    local expected=""
    if [[ ${1:-} =~ ^[0-9]+$ ]]; then
        expected=$1
        shift
    fi
    export PYTHONPATH="$PWD"
    "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
        --junitxml="$RUN_EVIDENCE/pytest.xml" "$@" 2>&1 | tee "$RUN_EVIDENCE/pytest.log" || return 1
    "${RUN_PYTHON:-python3}" - "$RUN_EVIDENCE/pytest.xml" "$expected" <<'PY'
import sys
import xml.etree.ElementTree as ET

cases = ET.parse(sys.argv[1]).findall(".//testcase")
if sys.argv[2]:
    assert len(cases) == int(sys.argv[2]), f"Ran {len(cases)} cases, expected {sys.argv[2]}"
else:
    assert cases, "Ran 0 cases"
assert not any(
    case.find(tag) is not None for case in cases for tag in ("error", "failure", "skipped")
), "Every selected case must pass"
PY
}

linux_app() {
    local app
    for app in "${RUN_KIT:?}/Ragon" "$RUN_KIT/desktop/Ragon" "$RUN_KIT"/Ragon-linux-*/Ragon; do
        if [[ -f $app && -x $app && -f $(dirname "$app")/resources/app.asar ]]; then
            realpath "$app"
            return
        fi
    done
    printf 'No packaged Linux desktop in RUN_KIT\n' >&2
    return 1
}

# Verify that the X server can compile a keymap before starting Electron.
check_linux_desktop_display() {
    local log="$RUN_EVIDENCE/desktop-runtime-xvfb.log"
    : > "$log"
    if xvfb-run -a -e "$log" true; then
        return 0
    fi
    if grep -Eq '(^|/)xkbcomp: (not found|No such file or directory)' "$log"; then
        run_blocked=1
        printf '%s\n' 'TOOLS-MISSING xkbcomp'
        return 75
    fi
    tail -n 25 "$log" >&2
    return 1
}

# Unpack any Xvfb or Electron/Chromium shared libraries missing on a headless Debian/Ubuntu host into $fixture.
prepare_linux_desktop_runtime() {
    local target=$1 ldd_output
    if command -v xvfb-run >/dev/null 2>&1 && command -v Xvfb >/dev/null 2>&1 &&
       command -v xauth >/dev/null 2>&1 && ldd_output=$(ldd "$target") &&
       [[ $ldd_output != *'=> not found'* ]]; then
        check_linux_desktop_display
        return $?
    fi
    if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-deb >/dev/null 2>&1; then
        printf 'Missing desktop runtime dependencies for %s\n' "$target" >&2
        if ldd_output=$(ldd "$target"); then
            printf '%s\n' "$ldd_output" | grep '=> not found' >&2 || true
        fi
        return 1
    fi
    local group pkg
    local -a groups=(
        xvfb xauth "libgtk-3-0t64 libgtk-3-0" libgbm1 "libasound2t64 libasound2"
        libnss3 libxss1 libxshmfence1 "libatk1.0-0t64 libatk1.0-0"
        "libatk-bridge2.0-0t64 libatk-bridge2.0-0" "libcups2t64 libcups2"
        libdrm2 libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3
        libxrandr2 libpango-1.0-0 libcairo2 "libatspi2.0-0t64 libatspi2.0-0"
    )
    local -a requested=() missing=()
    for group in "${groups[@]}"; do
        for pkg in $group; do
            if apt-cache policy "$pkg" 2>/dev/null |
               awk '/Candidate:/ && $2 != "(none)" { ok = 1 } END { exit !ok }'; then
                requested+=("$pkg")
                break
            fi
        done
    done
    while IFS= read -r pkg; do
        [[ -n $pkg ]] && missing+=("$pkg")
    done < <(apt-get -s --no-install-recommends install "${requested[@]}" |
        sed -n 's/^Inst \([^ ]*\).*/\1/p')
    if ((${#missing[@]} > 0)); then
        mkdir -p "$fixture/debs" "$fixture/native"
        (
            cd "$fixture/debs"
            apt-get download "${missing[@]}"
            for pkg in ./*.deb; do
                dpkg-deb -x "$pkg" "$fixture/native"
            done
        ) 2>&1 | tee "$RUN_EVIDENCE/desktop-runtime-debs.log"
    fi
    if [[ -d $fixture/native/usr/bin ]]; then
        export PATH="$fixture/native/usr/bin:$PATH"
    fi
    local arch dir
    arch=$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || true)
    for dir in \
        "$fixture/native/usr/lib${arch:+/$arch}" \
        "$fixture/native/lib${arch:+/$arch}" \
        "$fixture/native/usr/lib" \
        "$fixture/native/lib"; do
        if [[ -d $dir ]]; then
            export LD_LIBRARY_PATH="$dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        fi
    done
    if ! ldd_output=$(ldd "$target") || [[ $ldd_output == *'=> not found'* ]]; then
        printf 'Unresolved shared libraries remain for %s\n' "$target" >&2
        printf '%s\n' "${ldd_output:-}" | grep '=> not found' >&2 || true
        return 1
    fi
    check_linux_desktop_display
}

# Chromium starts its sandbox before Electron handles --version. The executable's
# own AppArmor profile applies to that startup. Only a sandbox refusal allows the
# test harness to retry without it. An unrelated startup error stays visible.
linux_sandbox_works() {
    local app=$1 probe log works=0
    probe=$(mktemp -d "${TMPDIR:-/tmp}/chromium-probe.XXXXXX") || return 0
    log="$probe/startup.log"
    if ! (
        ulimit -c 0
        xvfb-run -a env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u XDG_RUNTIME_DIR \
            -u ELECTRON_RUN_AS_NODE -u ELECTRON_DISABLE_SANDBOX \
            HOME="$probe" XDG_CONFIG_HOME="$probe" XDG_DATA_HOME="$probe" XDG_CACHE_HOME="$probe" \
            timeout -k 2 15 "$app" --version
    ) > "$log" 2>&1; then
        if grep -Eq 'No usable sandbox!|SUID sandbox helper binary was found, but is not configured correctly|Running as root without --no-sandbox is not supported|Failed to move to new namespace:.*Operation not permitted' "$log"; then
            works=1
        else
            cat "$log" >&2
        fi
    fi
    rm -rf -- "$probe"
    if ((works == 0)); then
        printf 'Chromium sandbox: on (%s)\n' "$app"
    else
        printf 'Chromium sandbox: off, --no-sandbox (%s)\n' "$app"
    fi
    return "$works"
}

prepare_linux_desktop() {
    export RAGON_GATE_APP
    RAGON_GATE_APP=$(linux_app)
    prepare_linux_desktop_runtime "$RAGON_GATE_APP"
    if [[ -z ${RAGON_E2E_APP_ARGS:-} ]] && ! linux_sandbox_works "$RAGON_GATE_APP"; then
        export RAGON_E2E_APP_ARGS="--no-sandbox"
    fi
    cd "$fixture/source/desktop/electron"
    install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
}

prepare_scripted_desktop() {
    node scripts/setup-electron.cjs 2>&1 | tee "$RUN_EVIDENCE/electron-runtime.log"
    local electron_bin="$PWD/node_modules/electron/dist/electron"
    if [[ $(uname -s) == Linux ]]; then
        prepare_linux_desktop_runtime "$electron_bin"
        if [[ -z ${RAGON_E2E_ELECTRON:-} ]] && ! linux_sandbox_works "$electron_bin"; then
            printf '#!/bin/sh\nexec "%s" --no-sandbox "$@"\n' "$electron_bin" > "$fixture/electron-nosandbox"
            chmod +x "$fixture/electron-nosandbox"
            export RAGON_E2E_ELECTRON="$fixture/electron-nosandbox"
        fi
    fi
    node_modules/.bin/asar extract "$(dirname "$RAGON_GATE_APP")/resources/app.asar" "$fixture/app"
    mv "$fixture/app/.vite" .
}

run_playwright() {
    local name=$1 expected=$2
    shift 2
    local output="$RUN_EVIDENCE/$name.json"
    env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
        xvfb-run -a node_modules/.bin/playwright test -c e2e/playwright.config.ts \
        --workers=1 --retries=0 --max-failures=1 --reporter=json --output="$RUN_EVIDENCE/$name" "$@" > "$output"
    node - "$output" "$expected" <<'JS'
const report = require(process.argv[2]);
function testsIn(suite) {
    return [
        ...(suite.specs ?? []).flatMap(spec => spec.tests),
        ...(suite.suites ?? []).flatMap(testsIn),
    ];
}
const tests = testsIn(report);
if (tests.length !== Number(process.argv[3]) || tests.some(test =>
    test.expectedStatus !== "passed" || test.results.length !== 1 || test.results[0].status !== "passed"
)) {
    throw new Error(`Expected ${process.argv[3]} passing Playwright cases: ${JSON.stringify(report.stats)}`);
}
console.log(`${tests.length} cases passed`);
JS
}

check_vitest() {
    local report=$1 expected=$2
    node - "$report" "$expected" <<'JS'
const { numPassedTests, numFailedTests, success } = require(process.argv[2]);
if (!success || numPassedTests !== Number(process.argv[3]) || numFailedTests) {
    throw new Error(`Expected ${process.argv[3]} passing cases, got ${numPassedTests}`);
}
JS
}
