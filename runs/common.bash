# Shared fixture and receipt handling for the Bash run scripts.
start_run() {
    issue=$1
    receipt=$2
    trap 'end_run "$?"' EXIT
    : "${RUN_REPO:?}" "${RUN_PLATFORM:?}" "${RUN_HEAD:?}" "${RUN_EVIDENCE:?}"
    [[ ${RUN_ISSUE:?} == "$issue" && $RUN_HEAD =~ ^[0-9a-f]{40}$ ]]
    mkdir -p "$RUN_EVIDENCE"
    RUN_EVIDENCE=$(cd "$RUN_EVIDENCE" && pwd -P)
    fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-$issue.XXXXXX")
    fixture=$(cd "$fixture" && pwd -P)
    export CI=1 GIT_TERMINAL_PROMPT=0 TMPDIR="$fixture"
    export PATH="$PATH:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.nvm/versions/node/v24.19.0/bin"
}

end_run() {
    local rc=$1 result=PASS
    trap - EXIT
    if [[ -n ${fixture:-} ]]; then
        rm -rf -- "$fixture" || rc=1
    fi
    if [[ $rc != 0 ]]; then
        result=FAIL
        rc=1
    fi
    printf "$receipt\n" "$issue" "$result" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"
    exit "$rc"
}

copy_source() {
    mkdir -p "$fixture/source"
    (cd "$RUN_REPO" && tar --exclude=node_modules --exclude=target -cf - "$@") |
        tar -xf - -C "$fixture/source"
    chmod -R u+rwX "$fixture/source"
}

install_js() {
    npm ci --ignore-scripts --no-audit --no-fund
}

require_mac_session() {
    [[ $RUN_PLATFORM == mac && $(uname -s) == Darwin && $(uname -m) == arm64 ]]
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
