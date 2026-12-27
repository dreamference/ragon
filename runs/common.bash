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
